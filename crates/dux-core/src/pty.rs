//! PTY-based terminal client plus the surface-agnostic cell types for its
//! terminal-grid snapshot: a CLI runs in a pseudo-terminal whose full grid each
//! surface converts to its own medium (the TUI to `ratatui`, the web to CSS).

use std::collections::VecDeque;
use std::env;
use std::ffi::OsStr;
use std::fmt::Write as _;
use std::io::Write;
use std::path::Path;
#[cfg(test)]
use std::sync::atomic::AtomicUsize;
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, OnceLock, PoisonError};
use std::thread;
use std::time::{Duration, Instant};

use alacritty_terminal::event::{Event, EventListener};
use alacritty_terminal::grid::{Dimensions, GridCell, Scroll};
use alacritty_terminal::index::{Column, Line};
use alacritty_terminal::term::cell::{Cell, Flags};
use alacritty_terminal::term::{self, Config, Term, TermMode};
use alacritty_terminal::vte::ansi::{
    Color as TermColor, CursorShape, NamedColor, Processor, Rgb, StdSyncHandler,
};
use anyhow::{Context, Result};
use compact_str::CompactString;
use portable_pty::{Child, CommandBuilder, MasterPty, NativePtySystem, PtySize, PtySystem};

use crate::logger;
use crate::scroll_margins::{ScrollRegion, ScrollRegionTracker};

/// A cell color, mirroring the variant set of `ratatui::style::Color` so the
/// snapshot needs no UI toolkit; the TUI converts 1:1 to `ratatui::Color`.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum CellColor {
    /// The terminal's default color.
    Reset,
    /// ANSI black (color 0).
    Black,
    /// ANSI red (color 1).
    Red,
    /// ANSI green (color 2).
    Green,
    /// ANSI yellow (color 3).
    Yellow,
    /// ANSI blue (color 4).
    Blue,
    /// ANSI magenta (color 5).
    Magenta,
    /// ANSI cyan (color 6).
    Cyan,
    /// ANSI white (color 7), which renders as a light gray.
    Gray,
    /// ANSI bright black (color 8), which renders as a dark gray.
    DarkGray,
    /// ANSI bright red (color 9).
    LightRed,
    /// ANSI bright green (color 10).
    LightGreen,
    /// ANSI bright yellow (color 11).
    LightYellow,
    /// ANSI bright blue (color 12).
    LightBlue,
    /// ANSI bright magenta (color 13).
    LightMagenta,
    /// ANSI bright cyan (color 14).
    LightCyan,
    /// ANSI bright white (color 15).
    White,
    /// A 24-bit color, as red, green and blue.
    Rgb(u8, u8, u8),
    /// A color from the 256-color palette, by index.
    Indexed(u8),
}

/// Which of a terminal's two screen buffers is showing.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ScreenBuffer {
    /// The main screen, with scrollback.
    Primary,
    /// The alternate screen full-screen apps draw on.
    Alternate,
}

/// Whether asking about a child's exit waits for it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum ExitWait {
    /// Wait until the child exits.
    Block,
    /// Answer at once.
    NoHang,
}

/// Which way a scroll moves the view.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ScrollDirection {
    /// Back into the scrollback.
    Up,
    /// Toward the live screen.
    Down,
}

/// Whether a snapshot interns the OSC 8 hyperlinks its cells carry.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Hyperlinks {
    /// Intern them, so each cell carries its link.
    Collect,
    /// Skip them: no cell carries a link.
    Skip,
}

/// Whether a plain bell counts as asking for attention (`attention_on_bell`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum BellPolicy {
    /// A bell counts.
    Counts,
    /// A bell is drained and ignored.
    Ignored,
}

/// The subset of text attributes the terminal grid carries, as a set of
/// flags. Mirrors the `ratatui::style::Modifier` flags the snapshot sets.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct CellModifier(u8);

impl CellModifier {
    /// Bold or increased intensity.
    pub const BOLD: Self = Self(1);
    /// Faint or decreased intensity.
    pub const DIM: Self = Self(1 << 1);
    /// Italic.
    pub const ITALIC: Self = Self(1 << 2);
    /// Underlined.
    pub const UNDERLINED: Self = Self(1 << 3);
    /// Reverse video: foreground and background swapped.
    pub const REVERSED: Self = Self(1 << 4);
    /// Struck through.
    pub const CROSSED_OUT: Self = Self(1 << 5);

    /// Whether every attribute in `other` is set here.
    pub fn contains(self, other: Self) -> bool {
        self.0 & other.0 == other.0
    }

    /// Set every attribute in `other`.
    pub fn insert(&mut self, other: Self) {
        self.0 |= other.0;
    }
}

impl std::ops::BitOr for CellModifier {
    type Output = Self;

    fn bitor(self, other: Self) -> Self {
        Self(self.0 | other.0)
    }
}

/// Where the terminal's cursor sits in a snapshot, in cells from the top-left.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct SnapshotCursor {
    /// The cursor's row, from 0.
    pub row: u16,
    /// The cursor's column, from 0.
    pub col: u16,
}

/// One visible cell of a terminal snapshot, with its text and style.
#[derive(Clone, Debug)]
pub struct SnapshotCell {
    /// The cell's row, from 0.
    pub row: u16,
    /// The cell's column, from 0.
    pub col: u16,
    /// The text the cell shows.
    pub symbol: CompactString,
    /// The foreground color.
    pub fg: CellColor,
    /// The background color.
    pub bg: CellColor,
    /// The text attributes.
    pub modifier: CellModifier,
    /// Index into [`TerminalSnapshot::links`] when this cell is part of an OSC 8
    /// hyperlink, else `None`; the TUI wraps the symbol in an OSC 8 pair so a
    /// capable host terminal renders it clickable.
    pub link: Option<u16>,
}

/// What a terminal shows at one moment: its size, its scrollback position, its cursor and its
/// cells.
#[derive(Clone, Debug)]
pub struct TerminalSnapshot {
    /// The visible height, in rows.
    pub rows: u16,
    /// The visible width, in columns.
    pub cols: u16,
    /// How many lines the view is scrolled back from the bottom.
    pub scrollback_offset: usize,
    /// How many lines of scrollback there are in all.
    pub scrollback_total: usize,
    /// The cursor, when it is visible.
    pub cursor: Option<SnapshotCursor>,
    /// The visible cells, wide-character spacers left out.
    pub cells: Vec<SnapshotCell>,
    /// Interned OSC 8 hyperlink URIs referenced by `cells[..].link`: one table
    /// per snapshot, so a link spanning many cells stores its URI once.
    pub links: Vec<String>,
}

/// Cap on the distinct OSC 8 hyperlink URIs interned in one snapshot. A real
/// frame references a handful; cells beyond the cap render as plain text
/// (`link = None`), so a flood of unique links cannot balloon the table.
const MAX_SNAPSHOT_LINKS: usize = 256;

/// The smallest grid a PTY is given: the emulator's own minimum rows, and two
/// columns because that is what one wide character needs. Below them the
/// emulator's arithmetic on the last column underflows.
pub const PTY_MIN_ROWS: u16 = 1;
/// The smallest grid a PTY is given, in columns; see [`PTY_MIN_ROWS`].
pub const PTY_MIN_COLS: u16 = 2;
/// The largest grid a PTY is given, well past what a full 8K display holds at a
/// small font. The bound is on memory: the emulator allocates every viewport and
/// scrollback cell at this width, so an unbounded `u16` square is tens of gigabytes.
pub const PTY_MAX_ROWS: u16 = 1024;
/// The largest grid a PTY is given, in columns; see [`PTY_MAX_ROWS`].
pub const PTY_MAX_COLS: u16 = 2048;

/// Whether `rows` by `cols` lies within the grid bounds a PTY supports.
pub const fn grid_in_bounds(rows: u16, cols: u16) -> bool {
    rows >= PTY_MIN_ROWS && rows <= PTY_MAX_ROWS && cols >= PTY_MIN_COLS && cols <= PTY_MAX_COLS
}

/// `rows` by `cols` pulled into the grid bounds a PTY supports: the grid a
/// PTY handed that size actually gets.
pub fn bounded_grid(rows: u16, cols: u16) -> (u16, u16) {
    (
        rows.clamp(PTY_MIN_ROWS, PTY_MAX_ROWS),
        cols.clamp(PTY_MIN_COLS, PTY_MAX_COLS),
    )
}

/// Whether an OSC 8 hyperlink URI is safe to forward to the host terminal: an
/// `http://` or `https://` scheme (case-insensitive) with no control bytes.
/// Mirrors the web link handler, so both surfaces treat the same links as
/// clickable and a `file://` or `javascript:` URI stays plain text on both.
fn is_forwardable_link_uri(uri: &str) -> bool {
    if uri.bytes().any(|b| b < 0x20 || b == 0x7f) {
        return false;
    }
    let lower = uri.to_ascii_lowercase();
    lower.starts_with("http://") || lower.starts_with("https://")
}

impl TerminalSnapshot {
    /// Create an empty snapshot suitable for reuse as a pre-allocated buffer.
    pub fn empty() -> Self {
        Self {
            rows: 0,
            cols: 0,
            scrollback_offset: 0,
            scrollback_total: 0,
            cursor: None,
            cells: Vec::new(),
            links: Vec::new(),
        }
    }
}

/// Build an ANSI byte sequence that repaints `snapshot`'s visible screen (no
/// scrollback replay) onto a freshly-connected client, restoring `scroll_region`
/// at the end. Order is load bearing: the cells address absolutely and setting a
/// region homes the cursor, so it is whole screen, cells, region, cursor.
pub(crate) fn synthesize_repaint(
    snapshot: &TerminalSnapshot,
    screen: ScreenBuffer,
    scroll_region: ScrollRegion,
) -> Vec<u8> {
    let mut out = String::new();
    if screen == ScreenBuffer::Alternate {
        out.push_str("\x1b[?1049h");
    }
    // Widen to the whole screen and turn origin mode off: a client arriving from
    // another PTY may carry either, and both would misplace every cell this paints.
    out.push_str("\x1b[?6l");
    out.push_str("\x1b[r");
    out.push_str("\x1b[2J\x1b[H");

    let mut cells: Vec<&SnapshotCell> = snapshot.cells.iter().collect();
    cells.sort_by_key(|c| (c.row, c.col));

    let mut expected_next: Option<(u16, u16)> = None;
    let mut last_style: Option<(CellColor, CellColor, CellModifier)> = None;
    for cell in cells {
        if expected_next != Some((cell.row, cell.col)) {
            let _ = write!(out, "\x1b[{};{}H", cell.row + 1, cell.col + 1);
        }
        let style = (cell.fg, cell.bg, cell.modifier);
        if last_style != Some(style) {
            out.push_str("\x1b[0m");
            out.push_str(&sgr_sequence(cell.fg, cell.bg, cell.modifier));
            last_style = Some(style);
        }
        out.push_str(cell.symbol.as_str());
        expected_next = Some((cell.row, cell.col + 1));
    }

    out.push_str("\x1b[0m");
    out.push_str(&scroll_region.decstbm_sequence());
    if let Some(cursor) = &snapshot.cursor {
        let _ = write!(out, "\x1b[{};{}H", cursor.row + 1, cursor.col + 1);
    }
    out.into_bytes()
}

/// DECSET/DECRST sequences re-asserting the child's terminal modes on a
/// (re)connecting client: a repaint rebuilds cells, and a mode set once at startup is
/// not a cell. Both polarities always go out, a full assignment rather than deltas.
/// The ANSI pair takes no `?`; origin mode is cleared by the repaint, not restored.
fn mode_restore_sequence(mode: TermMode) -> String {
    let mut out = String::with_capacity(96);
    let mut set = |code: u16, on: bool| {
        out.push_str("\x1b[?");
        out.push_str(&code.to_string());
        out.push(if on { 'h' } else { 'l' });
    };
    set(1, mode.contains(TermMode::APP_CURSOR));
    set(7, mode.contains(TermMode::LINE_WRAP));
    set(25, mode.contains(TermMode::SHOW_CURSOR));
    // The three mouse-TRACKING modes are one active protocol on the receiving end: a
    // DECRST of ANY of 1000/1002/1003 drops it to none, so every disable goes first
    // and the enable(s) last, ascending. alacritty keeps at most one set.
    let tracking = [
        (1000u16, TermMode::MOUSE_REPORT_CLICK),
        (1002, TermMode::MOUSE_DRAG),
        (1003, TermMode::MOUSE_MOTION),
    ];
    for (code, flag) in tracking {
        if !mode.contains(flag) {
            set(code, false);
        }
    }
    for (code, flag) in tracking {
        if mode.contains(flag) {
            set(code, true);
        }
    }
    set(1004, mode.contains(TermMode::FOCUS_IN_OUT));
    // The mouse ENCODING modes are independent of the tracking protocol and of
    // each other, so plain both-polarity assignment is correct here.
    set(1005, mode.contains(TermMode::UTF8_MOUSE));
    set(1006, mode.contains(TermMode::SGR_MOUSE));
    set(1007, mode.contains(TermMode::ALTERNATE_SCROLL));
    set(2004, mode.contains(TermMode::BRACKETED_PASTE));
    // The two ANSI (non-private) modes, so no `?`, emitted after the cells:
    // insert mode asserted first would push the replay's own output sideways as
    // it lands.
    let mut ansi_set = |code: u16, on: bool| {
        out.push_str("\x1b[");
        out.push_str(&code.to_string());
        out.push(if on { 'h' } else { 'l' });
    };
    ansi_set(4, mode.contains(TermMode::INSERT));
    ansi_set(20, mode.contains(TermMode::LINE_FEED_NEW_LINE));
    // Application keypad has no DECSET form; it is the two-byte DECKPAM/DECKPNM.
    out.push_str(if mode.contains(TermMode::APP_KEYPAD) {
        "\x1b="
    } else {
        "\x1b>"
    });
    out
}

/// Re-assert the child's cursor shape and repainted palette on a (re)connecting
/// client: a reset keeps palette overrides but re-defaults the cursor, so the palette
/// is reset then diffed and the cursor style always asserted, its baseline unknowable.
fn cursor_and_palette_restore_sequence(
    style: alacritty_terminal::vte::ansi::CursorStyle,
    colors: &term::color::Colors,
) -> String {
    use alacritty_terminal::vte::ansi::CursorShape;

    let mut out = String::new();

    // DECSCUSR pairs each shape with a blinking and a steady code; `Hidden` has no
    // spelling (`?25` carries visibility), and `HollowBlock` maps to the block codes
    // it came from.
    let code = match style.shape {
        CursorShape::Block | CursorShape::HollowBlock => Some(if style.blinking { 1 } else { 2 }),
        CursorShape::Underline => Some(if style.blinking { 3 } else { 4 }),
        CursorShape::Beam => Some(if style.blinking { 5 } else { 6 }),
        CursorShape::Hidden => None,
    };
    if let Some(code) = code {
        let _ = write!(out, "\x1b[{code} q");
    }

    // Reset every slot first: a client-side reset does not scrub these overrides.
    out.push_str("\x1b]104\x1b\\\x1b]110\x1b\\\x1b]111\x1b\\\x1b]112\x1b\\");

    // `Colors` is a fixed array with `None` for "never touched", so a `Some` is exactly
    // an entry the child repainted; the cursor colour comes from `OSC 12`.
    for index in 0..256usize {
        if let Some(rgb) = colors[index] {
            let _ = write!(out, "\x1b]4;{index};{}\x1b\\", osc_color(rgb));
        }
    }
    if let Some(rgb) = colors[alacritty_terminal::vte::ansi::NamedColor::Foreground] {
        let _ = write!(out, "\x1b]10;{}\x1b\\", osc_color(rgb));
    }
    if let Some(rgb) = colors[alacritty_terminal::vte::ansi::NamedColor::Background] {
        let _ = write!(out, "\x1b]11;{}\x1b\\", osc_color(rgb));
    }
    if let Some(rgb) = colors[alacritty_terminal::vte::ansi::NamedColor::Cursor] {
        let _ = write!(out, "\x1b]12;{}\x1b\\", osc_color(rgb));
    }
    out
}

/// An `rgb:RR/GG/BB` colour specification: the form xterm defines for `OSC 4` and
/// friends, and the one xterm.js parses most reliably.
fn osc_color(rgb: alacritty_terminal::vte::ansi::Rgb) -> String {
    format!("rgb:{:02x}/{:02x}/{:02x}", rgb.r, rgb.g, rgb.b)
}

fn sgr_sequence(fg: CellColor, bg: CellColor, modifier: CellModifier) -> String {
    let mut params: Vec<String> = Vec::new();
    for (attribute, code) in [
        (CellModifier::BOLD, "1"),
        (CellModifier::DIM, "2"),
        (CellModifier::ITALIC, "3"),
        (CellModifier::UNDERLINED, "4"),
        (CellModifier::REVERSED, "7"),
        (CellModifier::CROSSED_OUT, "9"),
    ] {
        if modifier.contains(attribute) {
            params.push(code.to_string());
        }
    }
    params.push(fg_sgr(fg));
    params.push(bg_sgr(bg));
    format!("\x1b[{}m", params.join(";"))
}

fn fg_sgr(color: CellColor) -> String {
    match color {
        CellColor::Reset => "39".to_string(),
        CellColor::Black => "30".to_string(),
        CellColor::Red => "31".to_string(),
        CellColor::Green => "32".to_string(),
        CellColor::Yellow => "33".to_string(),
        CellColor::Blue => "34".to_string(),
        CellColor::Magenta => "35".to_string(),
        CellColor::Cyan => "36".to_string(),
        CellColor::Gray => "37".to_string(),
        CellColor::DarkGray => "90".to_string(),
        CellColor::LightRed => "91".to_string(),
        CellColor::LightGreen => "92".to_string(),
        CellColor::LightYellow => "93".to_string(),
        CellColor::LightBlue => "94".to_string(),
        CellColor::LightMagenta => "95".to_string(),
        CellColor::LightCyan => "96".to_string(),
        CellColor::White => "97".to_string(),
        CellColor::Rgb(r, g, b) => format!("38;2;{r};{g};{b}"),
        CellColor::Indexed(n) => format!("38;5;{n}"),
    }
}

fn bg_sgr(color: CellColor) -> String {
    match color {
        CellColor::Reset => "49".to_string(),
        CellColor::Black => "40".to_string(),
        CellColor::Red => "41".to_string(),
        CellColor::Green => "42".to_string(),
        CellColor::Yellow => "43".to_string(),
        CellColor::Blue => "44".to_string(),
        CellColor::Magenta => "45".to_string(),
        CellColor::Cyan => "46".to_string(),
        CellColor::Gray => "47".to_string(),
        CellColor::DarkGray => "100".to_string(),
        CellColor::LightRed => "101".to_string(),
        CellColor::LightGreen => "102".to_string(),
        CellColor::LightYellow => "103".to_string(),
        CellColor::LightBlue => "104".to_string(),
        CellColor::LightMagenta => "105".to_string(),
        CellColor::LightCyan => "106".to_string(),
        CellColor::White => "107".to_string(),
        CellColor::Rgb(r, g, b) => format!("48;2;{r};{g};{b}"),
        CellColor::Indexed(n) => format!("48;5;{n}"),
    }
}

/// Ceiling on the grid rows one reconnect repaint replays; `agent_scrollback_lines` is
/// unbounded and the buffer is built under the terminal lock. Past it the most recent
/// lines are kept and the drop is logged.
const MAX_RECONNECT_REPLAY_LINES: i32 = 100_000;

/// Topmost grid line a reconnect repaint starts from: the buffer top, pulled down
/// when the replay would exceed [`MAX_RECONNECT_REPLAY_LINES`] rows.
fn clamp_replay_top(full_top: i32, bottom: i32) -> i32 {
    full_top.max(bottom + 1 - MAX_RECONNECT_REPLAY_LINES)
}

/// Depth, in chunks, of the PTY outbound write queue. Past it new chunks are dropped
/// rather than blocking the caller: a child that is not reading its input would
/// discard them anyway.
pub(crate) const PTY_WRITE_QUEUE_CAP: usize = 1024;

/// How long `PtyWriter::drop` waits for the writer thread to acknowledge shutdown
/// before abandoning the join; only a genuinely wedged write reaches it, and the
/// thread is then abandoned rather than hanging the dropping thread.
const PTY_WRITER_SHUTDOWN_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(2);

enum PtyWriteMsg {
    Bytes(Vec<u8>),
    /// Exit the writer thread unconditionally: sent by [`PtyWriter::drop`] so
    /// teardown does not depend on how many sender clones remain or whether a write
    /// is blocked.
    Shutdown,
}

/// Push a chunk onto a PTY write queue without blocking, reporting whether it was
/// taken. A full queue drops the chunk and a disconnected channel is a no-op; the drop
/// is reported rather than logged, so a caller can say so outside its critical section.
fn pty_queue_send(tx: &std::sync::mpsc::SyncSender<PtyWriteMsg>, bytes: Vec<u8>) -> bool {
    !matches!(
        tx.try_send(PtyWriteMsg::Bytes(bytes)),
        Err(std::sync::mpsc::TrySendError::Full(_))
    )
}

/// Report a chunk dropped by a full PTY write queue.
pub fn log_dropped_pty_write() {
    logger::debug(
        "PTY write queue full; dropping bytes for a child that is not draining its terminal",
    );
}

/// Owns the PTY master writer on a dedicated thread, fed over a bounded queue: only
/// that thread can block on a child that stopped reading, so neither the single engine
/// thread nor the reader wedges, and one writer keeps replies in submission order.
struct PtyWriter {
    /// The sender half of the write queue; `None` only transiently during `Drop`,
    /// after the shutdown signal and before the join.
    tx: Option<std::sync::mpsc::SyncSender<PtyWriteMsg>>,
    thread: Option<thread::JoinHandle<()>>,
    input_drops: Arc<InputDropEpisode>,
}

/// Input dropped by a full write queue, reported once per episode: an episode opens at
/// the first drop and closes when the writer drains the queue, and a later drop is
/// reported again once the last report has had its time on screen.
#[derive(Default)]
struct InputDropEpisode {
    /// Cleared by the writer thread each time it finds the queue empty.
    open: AtomicBool,
    /// Set by a drop, taken by [`InputDropEpisode::take_report`].
    dropped: AtomicBool,
    times: Mutex<InputDropTimes>,
}

#[derive(Default)]
struct InputDropTimes {
    /// The episode's first drop has not been reported yet.
    new_episode: bool,
    last_drop: Option<Instant>,
    last_report: Option<Instant>,
}

impl InputDropEpisode {
    fn note_drop(&self) {
        let opened = !self.open.swap(true, Ordering::AcqRel);
        {
            let mut times = self.times.lock().unwrap_or_else(PoisonError::into_inner);
            times.new_episode |= opened;
            times.last_drop = Some(Instant::now());
        }
        self.dropped.store(true, Ordering::Release);
    }

    /// Whether to report the drops since the last call: always for a new
    /// episode, and again for a drop that came at least `repeat_after` after
    /// the last report. `None` never reports an episode twice.
    fn take_report(&self, now: Instant, repeat_after: Option<Duration>) -> bool {
        if !self.dropped.swap(false, Ordering::AcqRel) {
            return false;
        }
        let mut times = self.times.lock().unwrap_or_else(PoisonError::into_inner);
        let repeat = match (repeat_after, times.last_drop, times.last_report) {
            (Some(after), Some(dropped), Some(reported)) => {
                dropped.saturating_duration_since(reported) >= after
            }
            _ => false,
        };
        let report = std::mem::take(&mut times.new_episode) || repeat;
        if report {
            times.last_report = Some(now);
        }
        report
    }
}

impl PtyWriter {
    /// Spawn the writer thread around the PTY master `writer`.
    fn spawn(mut writer: Box<dyn Write + Send>) -> Self {
        let (tx, rx) = std::sync::mpsc::sync_channel::<PtyWriteMsg>(PTY_WRITE_QUEUE_CAP);
        let input_drops = Arc::new(InputDropEpisode::default());
        let episode = Arc::clone(&input_drops);
        let next_message = move || {
            rx.try_recv().or_else(|_| {
                episode.open.store(false, Ordering::Release);
                rx.recv()
            })
        };
        let thread = thread::spawn(move || {
            // A blocking write only ever stalls this thread: teardown kills the
            // child's process group first, closing the PTY, and a `Shutdown` message
            // exits unconditionally whatever sender clones remain.
            while let Ok(PtyWriteMsg::Bytes(chunk)) = next_message() {
                if writer.write_all(&chunk).is_err() {
                    break;
                }
                let _ = writer.flush();
            }
        });
        Self {
            tx: Some(tx),
            thread: Some(thread),
            input_drops,
        }
    }

    /// A clonable handle for the reader thread to push parser replies through the
    /// same single writer, preserving submission order.
    fn sender(&self) -> std::sync::mpsc::SyncSender<PtyWriteMsg> {
        self.tx
            .as_ref()
            .expect("PtyWriter sender taken before Drop")
            .clone()
    }

    /// Queue bytes for the child, reporting whether the queue took them. Never
    /// blocks: a full queue drops the chunk and a gone writer thread is a no-op.
    fn send(&self, bytes: Vec<u8>) -> bool {
        let queued = match self.tx.as_ref() {
            Some(tx) => pty_queue_send(tx, bytes),
            None => true,
        };
        if !queued {
            self.input_drops.note_drop();
        }
        queued
    }

    /// See [`InputDropEpisode::take_report`].
    fn take_input_drop_report(&self, repeat_after: Option<Duration>) -> bool {
        self.input_drops.take_report(Instant::now(), repeat_after)
    }
}

impl Drop for PtyWriter {
    fn drop(&mut self) {
        // Send an explicit Shutdown rather than relying on channel disconnect: the
        // reader thread holds a clone of `tx`, so dropping ours would leave the
        // writer blocked in `recv` and the join below hanging.
        if let Some(tx) = self.tx.take() {
            // `try_send` never blocks: a full queue drops the Shutdown, and the
            // bounded join below then times out and abandons the thread; a
            // disconnected channel means the writer already exited.
            let _ = tx.try_send(PtyWriteMsg::Shutdown);
        }

        if let Some(handle) = self.thread.take() {
            // Bounded join: a normal teardown exits in microseconds; on timeout the
            // thread is abandoned rather than blocking the dropping thread, a last
            // resort for a wedged write.
            let (done_tx, done_rx) = std::sync::mpsc::sync_channel::<()>(0);
            thread::spawn(move || {
                let _ = handle.join();
                let _ = done_tx.send(());
            });
            if done_rx.recv_timeout(PTY_WRITER_SHUTDOWN_TIMEOUT).is_err() {
                logger::debug(
                    "PTY writer thread did not exit within timeout on shutdown; \
                     abandoning the thread (a write may have been wedged on a \
                     misbehaving child that holds the PTY slave open)",
                );
            }
        }
    }
}

/// Shared subscriber list: id-tagged senders fanned out by the PTY reader loop.
type SubscriberList = Arc<Mutex<Vec<(u64, std::sync::mpsc::Sender<Vec<u8>>)>>>;

/// Hand one chunk of raw PTY output to every live subscriber, pruning hung-up senders.
/// Callers must hold the terminal lock, so the fan-out and the ingest of the chunk are
/// one step with respect to [`PtyClient::subscribe_with_repaint`].
fn fan_out_to_subscribers(subscribers: &SubscriberList, data: &[u8]) {
    if let Ok(mut subs) = subscribers.lock()
        && !subs.is_empty()
    {
        subs.retain(|(_, tx)| tx.send(data.to_vec()).is_ok());
    }
}

/// RAII guard from [`PtyClient::subscribe`] and
/// [`PtyClient::subscribe_with_repaint`]; dropping it removes the subscriber
/// immediately.
#[derive(Debug)]
pub struct PtyViewerGuard {
    id: u64,
    subs: SubscriberList,
}

impl Drop for PtyViewerGuard {
    fn drop(&mut self) {
        if let Ok(mut subs) = self.subs.lock() {
            subs.retain(|(id, _)| *id != self.id);
        }
    }
}

/// Test-only gate pinning the resize critical section: after the ioctl it blocks
/// the resize, so a test can observe the reader thread queued on the terminal lock.
/// Keyed on one terminal's identity so a test never sees another test's reader.
#[cfg(test)]
struct ResizeTestGate {
    /// Address of the watched client's terminal `Arc`, compared by pointer.
    terminal: usize,
    /// Reader-thread chunks currently queued on that terminal's lock.
    waiting: AtomicUsize,
    /// Set once the resize is inside the critical section, past the ioctl.
    entered: AtomicBool,
    release: Mutex<bool>,
    released: std::sync::Condvar,
}

#[cfg(test)]
static RESIZE_TEST_GATE: Mutex<Option<Arc<ResizeTestGate>>> = Mutex::new(None);

#[cfg(test)]
fn resize_test_gate_for(terminal: &Arc<Mutex<TerminalState>>) -> Option<Arc<ResizeTestGate>> {
    let armed = RESIZE_TEST_GATE.lock().ok()?;
    let gate = armed.as_ref()?;
    (gate.terminal == Arc::as_ptr(terminal).addr()).then(|| Arc::clone(gate))
}

/// Called from inside the resize critical section, after the ioctl. Blocks until
/// the test releases the gate, keeping the window the bug lived in wide open.
#[cfg(test)]
fn resize_test_gate_hold(terminal: &Arc<Mutex<TerminalState>>) {
    let Some(gate) = resize_test_gate_for(terminal) else {
        return;
    };
    gate.entered.store(true, Ordering::Release);
    let mut released = gate.release.lock().expect("resize gate mutex poisoned");
    while !*released {
        released = gate
            .released
            .wait(released)
            .expect("resize gate mutex poisoned");
    }
}

/// Called from the reader thread immediately before it takes the terminal lock.
/// Returns a token whose drop records that the parse is no longer queued.
#[cfg(test)]
fn resize_test_gate_reader_waiting(terminal: &Arc<Mutex<TerminalState>>) -> Option<ReaderWaiting> {
    let gate = resize_test_gate_for(terminal)?;
    gate.waiting.fetch_add(1, Ordering::Release);
    Some(ReaderWaiting(gate))
}

#[cfg(test)]
struct ReaderWaiting(Arc<ResizeTestGate>);

#[cfg(test)]
impl Drop for ReaderWaiting {
    fn drop(&mut self) {
        self.0.waiting.fetch_sub(1, Ordering::Release);
    }
}

/// A PTY-based client that spawns a CLI tool in a pseudo-terminal and keeps a
/// full terminal grid with scrollback using `alacritty_terminal`.
pub struct PtyClient {
    master: Box<dyn MasterPty + Send>,
    /// Dedicated writer thread for the PTY master, fed over a bounded queue so a
    /// child that stops reading its input can never block the engine thread.
    writer: PtyWriter,
    terminal: Arc<Mutex<TerminalState>>,
    child: Box<dyn Child + Send + Sync>,
    /// The directory this PTY's child was spawned in, kept verbatim. Only a
    /// fallback: a shell's directory changes the moment someone types `cd`.
    spawn_dir: std::path::PathBuf,
    /// The scrollback ring capacity this PTY was spawned with, in lines. A config
    /// reload leaves a running PTY's ring alone, so callers must read this rather
    /// than the current config value.
    scrollback_capacity: usize,
    /// The child's exit status the first time [`PtyClient::try_wait`] observed it, plus
    /// the reap instant; `Child::try_wait` yields the status exactly once, so caching it
    /// keeps the first poller from consuming it for every later one.
    reaped: Option<(portable_pty::ExitStatus, Instant)>,
    /// When the child was spawned; paired with whichever of `exited_at` / `reaped`
    /// arrives first, it gives the run's real duration.
    spawned_at: Instant,
    /// The session the child leads (portable-pty calls `setsid`), recorded at spawn
    /// so what it leaves running can be found after the child is gone; `None` when
    /// the platform gave no pid.
    process_session: Option<crate::process_sessions::ProcessSession>,
    exited: Arc<AtomicBool>,
    /// When the reader thread reached end of input, written once immediately BEFORE
    /// it sets `exited`, so anyone who observes `exited` (an `Acquire` load paired
    /// with the `Release` store below) also sees this instant.
    exited_at: Arc<OnceLock<Instant>>,
    /// The read error that ended this PTY's reader loop, if one did; written once,
    /// before `exited`. It tells a child that closed its end apart from one dux
    /// stopped listening to, which the exit status cannot.
    read_error: Arc<OnceLock<String>>,
    has_output: Arc<AtomicBool>,
    /// Set by the reader thread or scroll/resize methods when the terminal state
    /// changes; cleared by `snapshot_into` after rebuilding the buffer.
    dirty: Arc<AtomicBool>,
    /// Set by the reader thread when new data arrives; cleared by
    /// `take_received_data`, which detects streaming activity without touching the
    /// snapshot dirty flag.
    received_data: Arc<AtomicBool>,
    /// Records the last resize so `take_received_data` can suppress the
    /// redraw burst that follows a `SIGWINCH`.
    last_resize_at: Mutex<Option<Instant>>,
    /// Live raw-byte subscribers (web clients), each entry tagged with a stable id
    /// so its [`PtyViewerGuard`] can remove its own slot on drop; the reader loop
    /// also prunes hung-up senders.
    subscribers: SubscriberList,
    /// Monotonically increasing counter used to assign unique ids to subscribers.
    next_sub_id: AtomicU64,
    /// Handle to the background reader thread. Joined in `Drop` (after the
    /// child is killed and reaped) so the thread does not outlive the client.
    reader_thread: Option<thread::JoinHandle<()>>,
    /// Consuming flag set by the reader loop's raw-byte scanner on a bare terminal
    /// bell (`0x07` outside any escape sequence), drained by
    /// [`PtyClient::take_attention`]; never set when signal tracking is off.
    attention_bell: Arc<AtomicBool>,
    /// Consuming flag set by the reader loop's raw-byte scanner on an `OSC 9` /
    /// `OSC 777` notification, drained by [`PtyClient::take_attention`].
    attention_notify: Arc<AtomicBool>,
    /// The most recent `OSC 9;4` progress report, or `None` if the agent never
    /// emitted one; read without consuming, with staleness left to the engine.
    progress: Arc<Mutex<Option<ProgressReport>>>,
    /// Bounded ring of whitelisted passthrough sequences (notifications, progress,
    /// clipboard SETs, kitty notifications), drained by
    /// [`PtyClient::take_passthrough`]; the oldest entries are dropped.
    passthrough: Arc<Mutex<VecDeque<crate::attention::CapturedSeq>>>,
    /// Conversation reports the reader found, for the engine to check.
    conversation_reports: Arc<Mutex<VecDeque<crate::conversation::ArrivedReport>>>,
    /// The program status records this launch's program reported.
    program_status: crate::program_status::SharedProgramStatus,
    /// Whether this launch listens to its program's status.
    listens_to_status: bool,
    /// The child's pid until dux begins to reap it, then 0.
    unreaped_child: Arc<AtomicU32>,
    /// Run once the child is gone, at the end of `Drop`: the engine records what is
    /// still running in the child's session at that moment. A mutex only so the
    /// client stays `Sync`.
    leader_exit_hook: Mutex<Option<crate::process_sessions::LeaderExitHook>>,
    /// The registry and session the hook records into, kept after the hook
    /// has run, so a drop can tell whether the record has landed.
    recording: Mutex<
        Option<(
            crate::process_sessions::AgentProcessRegistry,
            crate::process_sessions::ProcessSession,
        )>,
    >,
    /// What dux recorded still running in the child's session when the child exited
    /// (see `leader_exit_hook`); once the child is reaped, its group is signalled
    /// only while one of these is alive in it.
    recorded_members: Mutex<Option<RecordedMembers>>,
    /// Names of the inherited variables the launch did not pass on.
    held_back_variables: Vec<String>,
}

impl std::fmt::Debug for PtyClient {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("PtyClient")
            .field("spawn_dir", &self.spawn_dir)
            .field("scrollback_capacity", &self.scrollback_capacity)
            .field("process_session", &self.process_session)
            .field("spawned_at", &self.spawned_at)
            .finish_non_exhaustive()
    }
}

/// Where a client reads the members recorded for its child's session.
pub(crate) type RecordedMembers =
    Box<dyn Fn() -> Vec<crate::process_sessions::ProcessIdentity> + Send>;

/// Maximum number of captured passthrough sequences retained before the oldest is
/// dropped; the host is expected to drain every tick, so this bounds a burst or a
/// never-draining headless server.
const PASSTHROUGH_RING_CAP: usize = 64;
/// Maximum size of a single captured passthrough sequence. A larger one (a huge
/// OSC 52 clipboard payload, say) is dropped rather than buffered.
const PASSTHROUGH_SEQ_MAX: usize = 8 * 1024;
/// Most conversation reports kept for the engine; the oldest goes first, since
/// only the newest says what is on screen.
const CONVERSATION_REPORT_QUEUE_CAP: usize = 64;

/// The most recent `OSC 9;4` progress report an agent emitted, with the moment it
/// arrived; while fresh it overrides the output-activity heuristic, and `working`
/// mirrors [`crate::attention::AttentionEvent::Progress`].
#[derive(Debug, Clone, Copy)]
pub struct ProgressReport {
    /// Whether the agent reported it is working.
    pub working: bool,
    /// When the report arrived.
    pub at: Instant,
}

struct ReaderLoopState {
    terminal: Arc<Mutex<TerminalState>>,
    writer_tx: std::sync::mpsc::SyncSender<PtyWriteMsg>,
    exited: Arc<AtomicBool>,
    exited_at: Arc<OnceLock<Instant>>,
    read_error: Arc<OnceLock<String>>,
    /// What this PTY is running, for the reader thread's own log lines; the thread
    /// knows no tab id, so it names the process.
    label: String,
    has_output: Arc<AtomicBool>,
    dirty: Arc<AtomicBool>,
    received_data: Arc<AtomicBool>,
    subscribers: SubscriberList,
    attention_bell: Arc<AtomicBool>,
    attention_notify: Arc<AtomicBool>,
    progress: Arc<Mutex<Option<ProgressReport>>>,
    passthrough: Arc<Mutex<VecDeque<crate::attention::CapturedSeq>>>,
    track_agent_signals: bool,
    /// Conversation reports read and not yet taken by the engine, oldest first: a
    /// read can carry several.
    conversation_reports: Arc<Mutex<VecDeque<crate::conversation::ArrivedReport>>>,
    /// The CLI whose conversation reports the scanner reads, if it reads any.
    conversation_reports_of: Option<crate::known_cli::KnownCli>,
    /// The program status records, kept apart from the terminal so reading them
    /// never waits on a parse.
    program_status: crate::program_status::SharedProgramStatus,
    /// Whether the program's `OSC 7501` support question is answered.
    answers_status_question: bool,
    /// The child's pid until dux begins to reap it, then 0.
    unreaped_child: Arc<AtomicU32>,
}

/// A reply the emulator cannot give, owed for a query that ends `after` bytes into
/// the read.
struct OwedAnswer {
    after: usize,
    bytes: Vec<u8>,
}

impl ReaderLoopState {
    fn mark_eof(&self) {
        self.program_status
            .update(crate::program_status::ProgramStatus::end_running);
        // Publish the timestamp before the release-store so an observer that
        // sees `exited` also sees `exited_at`.
        let _ = self.exited_at.set(Instant::now());
        self.exited.store(true, Ordering::Release);
    }

    /// End the read side because reading FAILED rather than because the child closed it;
    /// the child may still be running, and the teardown that follows will kill it. The
    /// error is recorded and logged at warning level.
    fn mark_dead_after_read_error(&self, err: &std::io::Error) {
        let _ = self.read_error.set(err.to_string());
        logger::warn(&format!(
            "PTY read failed for {}: {err}. Treating the process as gone; its exit status will not be known.",
            self.label,
        ));
        self.mark_eof();
    }

    /// Scan a read for agent signals, returning the answers owed for its queries.
    fn scan_signals(
        &self,
        scanner: &mut crate::attention::AttentionScanner,
        overflow_seen: &mut u64,
        data: &[u8],
    ) -> Vec<OwedAnswer> {
        if !self.track_agent_signals {
            return Vec::new();
        }
        let mut captures = Vec::new();
        for event in scanner.scan_full(data, Some(&mut captures)) {
            match event {
                crate::attention::AttentionEvent::Bell => {
                    self.attention_bell.store(true, Ordering::Release);
                }
                crate::attention::AttentionEvent::Notify => {
                    self.attention_notify.store(true, Ordering::Release);
                }
                crate::attention::AttentionEvent::Progress { working } => {
                    if let Ok(mut slot) = self.progress.lock() {
                        *slot = Some(ProgressReport {
                            working,
                            at: Instant::now(),
                        });
                    }
                }
            }
        }
        let reports = scanner.take_reports();
        if !reports.is_empty() {
            // A push or a pop leaves the queue whole, so a panic that held it
            // loses no report.
            let mut queue = self
                .conversation_reports
                .lock()
                .unwrap_or_else(PoisonError::into_inner);
            for report in reports {
                if queue.len() >= CONVERSATION_REPORT_QUEUE_CAP {
                    queue.pop_front();
                }
                let leader =
                    Some(self.unreaped_child.load(Ordering::Acquire)).filter(|pid| *pid != 0);
                queue.push_back(crate::conversation::ArrivedReport::now(report, leader));
            }
        }
        let drops = scanner.overflow_drops();
        if drops != *overflow_seen {
            *overflow_seen = drops;
            logger::debug("attention scanner dropped an over-long unterminated escape sequence");
        }
        self.store_passthrough(captures);
        self.apply_status(scanner.take_status())
    }

    fn apply_status(&self, signals: Vec<crate::program_status::StatusSignal>) -> Vec<OwedAnswer> {
        use crate::program_status::StatusSignal;
        let mut answers = Vec::new();
        if signals.is_empty() {
            return answers;
        }
        self.program_status.update(|status| {
            for signal in signals {
                match signal {
                    StatusSignal::Report(report) => status.apply(report),
                    StatusSignal::FullReset => status.full_reset(),
                    StatusSignal::PromptStart => status.end_running(),
                    StatusSignal::SupportQuestion {
                        ends_at,
                        terminator,
                    } => {
                        if self.answers_status_question {
                            answers.push(OwedAnswer {
                                after: ends_at,
                                bytes: crate::program_status::support_reply(terminator),
                            });
                        }
                    }
                }
            }
        });
        answers
    }

    fn store_passthrough(&self, captures: Vec<crate::attention::CapturedSeq>) {
        if captures.is_empty() {
            return;
        }
        let Ok(mut ring) = self.passthrough.lock() else {
            return;
        };
        let mut dropped = 0u64;
        for sequence in captures {
            if sequence.bytes.len() > PASSTHROUGH_SEQ_MAX {
                dropped += 1;
                continue;
            }
            if ring.len() >= PASSTHROUGH_RING_CAP {
                ring.pop_front();
                dropped += 1;
            }
            ring.push_back(sequence);
        }
        if dropped != 0 {
            logger::warn(&format!(
                "passthrough ring dropped {dropped} captured sequence(s) (ring cap reached or an \
                 individual sequence exceeded the per-sequence size limit); the host will not \
                 see them"
            ));
        }
    }

    fn ingest(&self, data: &[u8], answers: &[OwedAnswer]) {
        #[cfg(test)]
        let _queued = resize_test_gate_reader_waiting(&self.terminal);
        // Fanout and grid parsing share this lock so a reconnect sees each byte
        // either in its snapshot or its live stream, never both.
        let Ok(mut terminal) = self.terminal.lock() else {
            fan_out_to_subscribers(&self.subscribers, data);
            return;
        };
        fan_out_to_subscribers(&self.subscribers, data);
        let replies = terminal.process_answering(data, answers);
        self.dirty.store(true, Ordering::Release);
        // Only an active-grid mutation counts as content activity; parser-only
        // status sequences still make the terminal dirty for rendering.
        if terminal.take_content_change() {
            self.received_data.store(true, Ordering::Release);
        }
        // Raised while the grid is still locked, so anyone who can see the parsed
        // output (every grid read takes this lock) also sees the flag; raised after
        // the release, a renderer could find the text and still draw the loading card.
        let newly_visible =
            !self.has_output.load(Ordering::Acquire) && terminal.has_visible_output();
        if newly_visible {
            self.has_output.store(true, Ordering::Release);
        }
        // Never hold the terminal lock while handing replies to the writer.
        drop(terminal);
        if !replies.is_empty() && !pty_queue_send(&self.writer_tx, replies) {
            log_dropped_pty_write();
        }
    }

    fn disconnect_subscribers(&self) {
        // Dropping every sender lets web forwarders observe disconnection when
        // the PTY exits instead of timing out indefinitely.
        if let Ok(mut subscribers) = self.subscribers.lock() {
            subscribers.clear();
        }
    }
}

/// The session a just-spawned child with pid `pid` leads, recorded as spawned.
fn note_spawned_child(pid: Option<u32>) -> Option<crate::process_sessions::ProcessSession> {
    let session = pid.map(crate::process_sessions::ProcessSession::started_now)?;
    crate::process_sessions::note_spawned(session);
    Some(session)
}

/// What fails when `command` cannot start in a PTY, naming the program as a name.
fn spawn_failure(command: &str) -> crate::answer::Refused {
    crate::answer::Refused::prose(
        crate::prose::Prose::new()
            .text("failed to spawn ")
            .quoted(command)
            .text(" in PTY"),
    )
}

/// Whether `command` names a program a spawn would find, on the `PATH` that `env`
/// or dux's own environment gives. One named from its start folder is left to the child.
fn can_be_run(command: &str, env: &[(String, String)]) -> bool {
    let runs = |path: &Path| {
        path.is_file() && rustix::fs::access(path, rustix::fs::Access::EXEC_OK).is_ok()
    };
    if command.contains('/') {
        let path = Path::new(command);
        return path.is_relative() || runs(path);
    }
    let path = env
        .iter()
        .rev()
        .find(|(name, _)| name == "PATH")
        .map(|(_, value)| std::ffi::OsString::from(value))
        .or_else(|| std::env::var_os("PATH"))
        .unwrap_or_default();
    std::env::split_paths(&path).any(|dir| runs(&dir.join(command)))
}

impl PtyClient {
    /// Spawn a CLI command in a new PTY with the given size.
    ///
    /// # Errors
    ///
    /// Fails as [`Self::spawn_with_env`] does.
    pub fn spawn(
        command: &str,
        args: &[String],
        cwd: &Path,
        rows: u16,
        cols: u16,
        scrollback_lines: usize,
    ) -> Result<Self> {
        Self::spawn_with_env(command, args, cwd, rows, cols, scrollback_lines, &[])
    }

    /// Spawn with an explicit environment, agent signal tracking ON and no
    /// terminal-identity mutation: the path agent tabs use. Companion terminals go
    /// through [`PtyClient::spawn_with_env_opts`].
    ///
    /// # Errors
    ///
    /// Fails when the pseudo-terminal cannot be opened or the command cannot be spawned in it.
    pub fn spawn_with_env(
        command: &str,
        args: &[String],
        cwd: &Path,
        rows: u16,
        cols: u16,
        scrollback_lines: usize,
        env: &[(String, String)],
    ) -> Result<Self> {
        Self::spawn_with_env_opts(
            command,
            args,
            cwd,
            rows,
            cols,
            scrollback_lines,
            PtySpawnOptions {
                env,
                track_agent_signals: true,
                conversation_reports_of: None,
                answers_status_question: true,
                identity: &crate::term_identity::TerminalIdentity::default(),
                agent_environment: None,
            },
        )
    }

    /// [`Self::spawn_with_env_opts`] for a caller that may not wait on `cwd`, which can be
    /// on a drive that does not answer: the child enters it, where a spawn waits for that.
    /// The terminal says so when the folder has not answered within
    /// [`crate::folder_wait::SILENT_AFTER`], and clears that once it does. A folder
    /// the child cannot enter starts nothing: the terminal says why and stays open.
    pub(crate) fn spawn_entering(
        command: &str,
        args: &[String],
        cwd: &Path,
        (rows, cols): (u16, u16),
        scrollback_lines: usize,
        opts: PtySpawnOptions<'_>,
    ) -> Result<Self> {
        // The shell gives way to the program, so its pid and session are the program's.
        // A child tries the folder while the shell waits on the timer; both end by SIGKILL,
        // which no shell can miss. bash reports a killed job on stderr, silenced until exec.
        const ENTER: &str = r#"exec 3>&2 2>/dev/null
sleep "$2" </dev/null >/dev/null 3>&- & dux_timer=$!
( cd -- "$1"; kill -s KILL $dux_timer ) </dev/null >/dev/null 3>&- & dux_probe=$!
dux_said=
if wait $dux_timer; then
  printf '%s\r\n' "$3"; dux_said=1; kill -s KILL $dux_probe
fi
wait $dux_probe
if cd -- "$1"; then
  [ -z "$dux_said" ] || printf '\033[H\033[2J'
  unset OLDPWD; shift 4; exec "$@" 2>&3 3>&-
fi
printf '%s\r\n' "$4"
while read -r _; do :; done"#;
        #[cfg(any(test, feature = "test-support"))]
        crate::test_provider::refuse_unlisted_spawn(command)?;
        if !can_be_run(command, opts.env) {
            return Err(spawn_failure(command).into());
        }
        let cwd_text = cwd.to_string_lossy().into_owned();
        let shown = crate::home_path::shorten_home(cwd);
        let silent = format!(
            "The folder {shown} did not answer within {} seconds. Check that the drive or \
             network share it is on is connected; this terminal opens there once the folder \
             answers.",
            crate::folder_wait::SILENT_AFTER.as_secs()
        );
        let failed = format!(
            "dux could not enter the folder {shown}, so it started nothing in this terminal. \
             Check that the folder is there and that you may enter it, then close this \
             terminal and open a new one."
        );
        let silent_after = crate::folder_wait::SILENT_AFTER.as_secs().to_string();
        let entering: Vec<String> = [
            "-c",
            ENTER,
            "sh",
            &cwd_text,
            &silent_after,
            &silent,
            &failed,
            command,
        ]
        .into_iter()
        .map(str::to_string)
        .chain(args.iter().cloned())
        .collect();
        let mut client = Self::spawn_with_env_opts(
            "/bin/sh",
            &entering,
            Path::new("/"),
            rows,
            cols,
            scrollback_lines,
            opts,
        )?;
        client.spawn_dir = cwd.to_path_buf();
        Ok(client)
    }

    /// Spawn with an explicit environment, signal-tracking and identity choice. With
    /// `track_agent_signals` false the reader skips the attention scanner, so
    /// `take_attention` stays `false` and `progress_report` stays `None`.
    pub(crate) fn spawn_with_env_opts(
        command: &str,
        args: &[String],
        cwd: &Path,
        rows: u16,
        cols: u16,
        scrollback_lines: usize,
        opts: PtySpawnOptions<'_>,
    ) -> Result<Self> {
        let PtySpawnOptions {
            env,
            identity,
            agent_environment,
            ..
        } = opts;
        // Test builds only: exec nothing but the harmless stand-ins, so no test
        // can reach a developer's real agent CLI.
        #[cfg(any(test, feature = "test-support"))]
        crate::test_provider::refuse_unlisted_spawn(command)?;
        let (rows, cols) = bounded_grid(rows, cols);
        let pair = NativePtySystem::default()
            .openpty(PtySize {
                rows,
                cols,
                pixel_width: 0,
                pixel_height: 0,
            })
            .context("failed to open PTY")?;

        let (cmd, held_back) = pty_command(command, args, cwd, env, identity, agent_environment);
        let mut child = pair
            .slave
            .spawn_command(cmd)
            .with_context(|| spawn_failure(command))?;

        // Drop slave so reads on master get EOF when child exits.
        drop(pair.slave);

        let (reader, pty_writer) = master_reader_and_writer(pair.master.as_ref(), child.as_mut())?;

        let terminal_state = TerminalState::new(rows, cols, scrollback_lines);
        let terminal = Arc::new(Mutex::new(terminal_state));
        // The bell flag is driven by the raw-byte scanner (the single bell-detection
        // path), not by the emulator, so it is an independent flag like
        // `attention_notify`.
        let attention_bell = Arc::new(AtomicBool::new(false));
        let writer = PtyWriter::spawn(pty_writer);
        let writer_tx = writer.sender();
        let exited = Arc::new(AtomicBool::new(false));
        let exited_at: Arc<OnceLock<Instant>> = Arc::new(OnceLock::new());
        let read_error: Arc<OnceLock<String>> = Arc::new(OnceLock::new());
        let has_output = Arc::new(AtomicBool::new(false));
        let dirty = Arc::new(AtomicBool::new(true));
        let received_data = Arc::new(AtomicBool::new(false));
        let subscribers: SubscriberList = Arc::new(Mutex::new(Vec::new()));
        let attention_notify = Arc::new(AtomicBool::new(false));
        let progress: Arc<Mutex<Option<ProgressReport>>> = Arc::new(Mutex::new(None));
        let passthrough: Arc<Mutex<VecDeque<crate::attention::CapturedSeq>>> =
            Arc::new(Mutex::new(VecDeque::new()));
        let conversation_reports = Arc::new(Mutex::new(VecDeque::new()));
        let program_status = crate::program_status::SharedProgramStatus::default();
        let unreaped_child = Arc::new(AtomicU32::new(child.process_id().unwrap_or(0)));

        let reader_state = ReaderLoopState {
            terminal: Arc::clone(&terminal),
            writer_tx,
            exited: Arc::clone(&exited),
            exited_at: Arc::clone(&exited_at),
            read_error: Arc::clone(&read_error),
            // quote-ok: a label for dux.log, never a status.
            label: format!("\"{command}\" in {}", cwd.display()),
            has_output: Arc::clone(&has_output),
            dirty: Arc::clone(&dirty),
            received_data: Arc::clone(&received_data),
            subscribers: Arc::clone(&subscribers),
            attention_bell: Arc::clone(&attention_bell),
            attention_notify: Arc::clone(&attention_notify),
            progress: Arc::clone(&progress),
            passthrough: Arc::clone(&passthrough),
            track_agent_signals: opts.track_agent_signals,
            conversation_reports: Arc::clone(&conversation_reports),
            conversation_reports_of: opts.conversation_reports_of,
            program_status: program_status.clone(),
            answers_status_question: opts.answers_status_question,
            unreaped_child: Arc::clone(&unreaped_child),
        };
        let reader_thread = thread::spawn(move || Self::reader_loop(reader, &reader_state));
        let process_session = note_spawned_child(child.process_id());

        Ok(Self {
            master: pair.master,
            writer,
            terminal,
            child,
            spawn_dir: cwd.to_path_buf(),
            scrollback_capacity: scrollback_lines,
            reaped: None,
            spawned_at: Instant::now(),
            process_session,
            exited,
            read_error,
            exited_at,
            has_output,
            dirty,
            received_data,
            last_resize_at: Mutex::new(None),
            subscribers,
            next_sub_id: AtomicU64::new(0),
            reader_thread: Some(reader_thread),
            attention_bell,
            attention_notify,
            progress,
            passthrough,
            conversation_reports,
            program_status,
            listens_to_status: opts.answers_status_question,
            unreaped_child,
            leader_exit_hook: Mutex::new(None),
            recording: Mutex::new(None),
            recorded_members: Mutex::new(None),
            held_back_variables: held_back,
        })
    }

    /// The names of the variables dux held back from this launch, sorted; never
    /// their values.
    pub fn held_back_variables(&self) -> &[String] {
        &self.held_back_variables
    }

    /// The group signal this client's drop must defer, or `None` when it is
    /// decided now: the child is not reaped, its record has landed, or there
    /// is no record to wait for (see [`reaped_group_plan`]).
    fn deferred_group_signal(&self) -> Option<DeferredGroupSignal> {
        self.reaped.as_ref()?;
        let group = self.child.process_id()?;
        let (registry, session) = self.recording.lock().ok()?.clone()?;
        let recording = if registry.recording_in_flight(session) {
            Recording::InFlight
        } else {
            Recording::Landed
        };
        if reaped_group_plan(recording) != GroupPlan::Deferred {
            return None;
        }
        let members = self.recorded_members.lock().ok()?.take()?;
        Some(DeferredGroupSignal {
            registry,
            session,
            group,
            members,
        })
    }

    /// The pid to signal the child at, or `None` when there is none to
    /// signal: no pid known, or the child already reaped (its pid is free and
    /// may name an unrelated process by now).
    fn child_to_signal(&self) -> Option<rustix::process::Pid> {
        if self.reaped.is_some() {
            return None;
        }
        rustix::process::Pid::from_raw(self.child.process_id()?.cast_signed())
    }

    /// Whether the child has exited, asked WITHOUT reaping it (`WNOWAIT`), so its pid
    /// and session number stay allocated until `try_wait` or `wait` reaps it. `None`
    /// when the question cannot be asked, and the caller then reaps as before.
    fn child_exit_unreaped(&self, wait: ExitWait) -> Option<bool> {
        let pid = rustix::process::Pid::from_raw(self.child.process_id()?.cast_signed())?;
        let mut options =
            rustix::process::WaitIdOptions::EXITED | rustix::process::WaitIdOptions::NOWAIT;
        if wait == ExitWait::NoHang {
            options |= rustix::process::WaitIdOptions::NOHANG;
        }
        loop {
            match rustix::process::waitid(rustix::process::WaitId::Pid(pid), options) {
                Ok(Some(_)) => return Some(true),
                Ok(None) => return Some(false),
                Err(rustix::io::Errno::INTR) => {}
                Err(_) => return None,
            }
        }
    }

    /// Set where the members recorded for the child's session are read from
    /// (see the field).
    pub(crate) fn set_recorded_members(&self, source: RecordedMembers) {
        if let Ok(mut slot) = self.recorded_members.lock() {
            *slot = Some(source);
        }
    }

    /// Whether the child's own process group may still be signalled: always before
    /// the reap, and after only while a member dux recorded is alive in it.
    fn child_group_signallable(&self, group: u32) -> bool {
        if self.reaped.is_none() {
            return true;
        }
        let recorded = self
            .recorded_members
            .lock()
            .ok()
            .and_then(|slot| slot.as_ref().map(|source| source()))
            .unwrap_or_default();
        crate::process_sessions::group_reserved_by(
            group,
            &recorded,
            &crate::process_sessions::member_state,
        )
    }

    /// Set what runs once this client's child is gone (see the field).
    pub(crate) fn set_leader_exit_hook(
        &self,
        hook: impl Into<crate::process_sessions::LeaderExitHook>,
    ) {
        let hook = hook.into();
        if let Ok(mut slot) = self.recording.lock() {
            *slot = hook.recording();
        }
        if let Ok(mut slot) = self.leader_exit_hook.lock() {
            *slot = Some(hook);
        }
    }

    /// Run the leader-exit hook now, once: a quit calls it after every child has
    /// stopped, because the clients themselves may never drop before the process
    /// exits.
    pub(crate) fn fire_leader_exit_hook(&self) {
        if let Some(hook) = self
            .leader_exit_hook
            .lock()
            .ok()
            .and_then(|mut slot| slot.take())
        {
            hook.run();
        }
    }

    fn reader_loop(mut reader: Box<dyn std::io::Read + Send>, state: &ReaderLoopState) {
        let mut buf = [0u8; 4096];
        let mut scanner = match state.conversation_reports_of {
            Some(cli) => crate::attention::AttentionScanner::reading_reports(cli),
            None => crate::attention::AttentionScanner::new(),
        }
        .reading_status();
        let mut overflow_seen = 0u64;
        loop {
            match crate::io_retry::retry_on_interrupt(|| reader.read(&mut buf)) {
                Ok(0) => {
                    state.mark_eof();
                    break;
                }
                Ok(n) => {
                    let data = &buf[..n];
                    let answers = state.scan_signals(&mut scanner, &mut overflow_seen, data);

                    // Ingest holds the terminal lock across grid parsing and fanout,
                    // so a reconnect snapshot cannot contain bytes that its live
                    // stream also receives.
                    state.ingest(data, &answers);
                }
                Err(err) => {
                    state.mark_dead_after_read_error(&err);
                    break;
                }
            }
        }
        state.disconnect_subscribers();
    }

    /// Write raw bytes to the PTY and mark the terminal dirty, so the next frame
    /// rebuilds without waiting for the child's echo.
    ///
    /// # Errors
    ///
    /// Fails when the write to the PTY fails.
    pub fn write_bytes(&self, bytes: &[u8]) -> Result<()> {
        // Hand the bytes to the writer thread and return at once: a blocked write can
        // only stall that thread, never this caller. Delivery is best-effort, and the
        // `Result` is retained for API stability with existing callers.
        if !self.enqueue_bytes(bytes) {
            log_dropped_pty_write();
        }
        Ok(())
    }

    /// The same write with the drop left unreported, so the caller can report it after
    /// releasing whatever it holds; [`crate::logger`] takes the log-file mutex, which
    /// must not happen inside the PTY-ownership critical section.
    pub fn enqueue_bytes(&self, bytes: &[u8]) -> bool {
        let queued = self.writer.send(bytes.to_vec());
        self.dirty.store(true, Ordering::Release);
        queued
    }

    /// Whether input written to this pty was dropped by a full write queue and should be
    /// said: `true` once per episode, and again for a drop at least `repeat_after` after
    /// the last `true`; an episode ends when the program reads what is queued.
    pub fn take_input_drop_report(&self, repeat_after: Option<Duration>) -> bool {
        self.writer.take_input_drop_report(repeat_after)
    }

    /// Get an owned snapshot of the currently visible terminal viewport.
    ///
    /// # Panics
    ///
    /// Panics when the terminal lock is poisoned by an earlier panic while it was held.
    pub fn snapshot(&self) -> TerminalSnapshot {
        let terminal = self.terminal.lock().expect("terminal mutex poisoned");
        terminal.snapshot()
    }

    /// How many live subscribers are on this PTY's byte stream, which is how many
    /// browsers have it open: the TUI renders from the grid and never subscribes.
    /// A poisoned lock answers zero rather than taking the process down over an
    /// indicator.
    pub fn subscriber_count(&self) -> usize {
        self.subscribers.lock().map_or(0, |subs| subs.len())
    }

    /// Subscribe to the live raw-byte stream. The receiver gets every chunk read from
    /// now on; dropping the guard removes this subscriber, and the receiver then sees
    /// disconnection. The channel is unbounded on purpose: the reader fans out under
    /// the terminal lock and must never wait on a viewer.
    ///
    /// # Panics
    ///
    /// Panics when the subscribers lock is poisoned by an earlier panic while it was held.
    pub fn subscribe(&self) -> (PtyViewerGuard, std::sync::mpsc::Receiver<Vec<u8>>) {
        let (tx, rx) = std::sync::mpsc::channel();
        let id = self.next_sub_id.fetch_add(1, Ordering::Relaxed);
        // The reader clears the subscriber list once, on exit, and never again. A
        // subscriber registered after that clear would never be disconnected, so
        // reading `exited` under the same lock makes the check and the push one step
        // against it: either this push lands first and the clear removes it, or the
        // clear came first and `exited` reads true here.
        let mut subs = self.subscribers.lock().expect("subscribers mutex poisoned");
        if !self.is_exited() {
            subs.push((id, tx));
        }
        drop(subs);
        let guard = PtyViewerGuard {
            id,
            subs: Arc::clone(&self.subscribers),
        };
        (guard, rx)
    }

    /// Subscribe and also return an ANSI repaint of the current screen, so a
    /// freshly-connected client can prime its terminal before the live stream.
    /// Registration and the snapshot share one hold of the terminal lock, which the
    /// reader also holds across its fan-out and ingest, so each byte arrives exactly
    /// once, from the repaint or the channel. Hold the guard for the connection.
    ///
    /// # Panics
    ///
    /// Panics when the terminal or subscribers lock is poisoned by an earlier panic while it was
    /// held.
    pub fn subscribe_with_repaint(
        &self,
    ) -> (PtyViewerGuard, Vec<u8>, std::sync::mpsc::Receiver<Vec<u8>>) {
        let terminal = self.terminal.lock().expect("terminal mutex poisoned");
        // Order within the lock is immaterial; register first so the receiver exists
        // before anything is read off the grid.
        let (guard, rx) = self.subscribe();
        let repaint = terminal.reconnect_repaint();
        drop(terminal);
        (guard, repaint, rx)
    }

    /// Fill `target` with the current terminal viewport, reusing its `cells`
    /// allocation; returns whether it rebuilt, `false` when nothing changed. With
    /// `links` off, no cell carries a `link` and interning is skipped.
    ///
    /// # Panics
    ///
    /// Panics when the terminal lock is poisoned by an earlier panic while it was held.
    pub fn snapshot_into(&self, target: &mut TerminalSnapshot, links: Hyperlinks) -> bool {
        if !self.dirty.swap(false, Ordering::AcqRel) {
            return false;
        }
        let terminal = self.terminal.lock().expect("terminal mutex poisoned");
        terminal.snapshot_into(target, links);
        true
    }

    /// How many lines the view is scrolled back from the bottom.
    ///
    /// # Panics
    ///
    /// Panics when the terminal lock is poisoned by an earlier panic while it was held.
    pub fn scrollback_offset(&self) -> usize {
        let terminal = self.terminal.lock().expect("terminal mutex poisoned");
        terminal.scrollback_offset()
    }

    /// Adjust the scrollback offset. Scrolling only moves the VIEW: the reader keeps
    /// parsing the child's output into the grid.
    pub fn scroll(&self, direction: ScrollDirection, amount: usize) {
        self.mutate_scroll(|t| t.scroll(direction, amount));
    }

    /// The scrollback ring capacity this PTY actually has, in lines; fixed at spawn,
    /// so a config reload does not reach a running PTY.
    pub fn scrollback_capacity(&self) -> usize {
        self.scrollback_capacity
    }

    /// Set the scrollback offset (0 = normal view, positive = scrolled back).
    pub fn set_scrollback(&self, rows: usize) {
        self.mutate_scroll(|t| t.set_scrollback(rows));
    }

    /// Run a closure under the terminal lock and mark the grid dirty so the next
    /// snapshot rebuilds.
    fn mutate_scroll<F>(&self, mutate: F)
    where
        F: FnOnce(&mut TerminalState),
    {
        let Ok(mut terminal) = self.terminal.lock() else {
            return;
        };
        mutate(&mut terminal);
        self.dirty.store(true, Ordering::Release);
    }

    /// Whether the child switched to the alternate screen buffer (e.g. `CSI ?1049h`),
    /// which has no scrollback, so a surface can suppress scrollback affordances.
    pub fn is_alt_screen(&self) -> bool {
        self.terminal.lock().is_ok_and(|t| t.is_alt_screen())
    }

    /// The child's current grid as `(rows, cols)`, read under the terminal lock.
    /// Every attached browser renders the same byte stream, so a viewer compares
    /// this against its own grid; `None` only when the lock is poisoned, which a
    /// caller reports as "this server does not know" rather than inventing a size.
    pub fn grid_size(&self) -> Option<(u16, u16)> {
        self.terminal.lock().ok().map(|t| (t.rows, t.cols))
    }

    /// Resize the PTY and the internal terminal parser.
    ///
    /// The kernel resize and the emulator resize are ONE critical section:
    /// `TIOCSWINSZ` delivers `SIGWINCH`, and taking the lock first stops a child's
    /// repaint being parsed into the OLD geometry. A geometry outside the supported
    /// bounds is pulled into them.
    ///
    /// # Errors
    ///
    /// Fails when the PTY cannot be resized.
    pub fn resize(&self, rows: u16, cols: u16) -> Result<()> {
        let (rows, cols) = bounded_grid(rows, cols);
        // A resize can move the scrollback offset (a taller viewport pulls history in
        // and resets it); that is a view change only, so marking the grid dirty is
        // all it needs.
        let guard = self.terminal.lock();
        self.master
            .resize(PtySize {
                rows,
                cols,
                pixel_width: 0,
                pixel_height: 0,
            })
            .context("failed to resize PTY")?;
        #[cfg(test)]
        resize_test_gate_hold(&self.terminal);
        if let Ok(mut terminal) = guard {
            terminal.resize(rows, cols);
            self.dirty.store(true, Ordering::Release);
        }
        if let Ok(mut ts) = self.last_resize_at.lock() {
            *ts = Some(Instant::now());
        }
        Ok(())
    }

    /// Force the dirty flag on so the next `snapshot_into` rebuilds.
    pub fn mark_dirty(&self) {
        self.dirty.store(true, Ordering::Release);
    }

    /// Check whether the child process has exited (reader thread detected EOF).
    pub fn is_exited(&self) -> bool {
        self.exited.load(Ordering::Acquire)
    }

    /// Whether a RUNNING child still holds this PTY: neither end of input nor a
    /// reaped exit status has arrived. [`PtyClient::is_exited`] alone is narrower: a
    /// child reaped while something else holds the PTY open reads as running to it,
    /// so every "may I launch over this tab" question asks this instead.
    pub fn is_live(&self) -> bool {
        !self.is_exited() && self.reaped_at().is_none()
    }

    /// Check whether the PTY has received any output from the child process.
    pub fn has_output(&self) -> bool {
        self.has_output.load(Ordering::Acquire)
    }

    /// Whether the child left any READABLE TEXT behind: a non-whitespace character in
    /// a cell of the ACTIVE screen or its scrollback. A child on the alternate screen
    /// has no scrollback, so its active screen is the whole answer; a poisoned lock
    /// answers `false`, which starts a fresh session.
    pub(crate) fn has_readable_output(&self) -> bool {
        self.terminal.lock().is_ok_and(|t| t.has_readable_output())
    }

    /// Returns `true` if the terminal has no scrollback and at most `threshold`
    /// visible lines with content; used to detect a resume that printed a short error
    /// and exited.
    pub(crate) fn has_minimal_output(&self, threshold: usize) -> bool {
        self.terminal
            .lock()
            .map_or(true, |t| t.has_minimal_output(threshold))
    }

    /// Returns a short plain-text excerpt from the visible terminal viewport.
    pub fn visible_text_excerpt(&self, max_lines: usize) -> String {
        self.terminal
            .lock()
            .map_or_default(|t| t.visible_text_excerpt(max_lines))
    }

    /// Whether the grid has changes the next snapshot would pick up, WITHOUT
    /// consuming the flag; a superset of `take_received_data`, which reports content
    /// changes only.
    pub fn has_pending_output(&self) -> bool {
        self.dirty.load(Ordering::Acquire)
    }

    /// Returns `true` if the PTY received data since the last call, then clears the
    /// flag, suppressing a redraw burst within 500ms of a resize so the child's
    /// reaction to `SIGWINCH` does not read as streaming activity.
    pub(crate) fn take_received_data(&self) -> bool {
        if !self.received_data.swap(false, Ordering::AcqRel) {
            return false;
        }
        // Ignore data that arrived within 500ms of a resize: it's almost
        // certainly the child redrawing in response to SIGWINCH.
        if let Ok(ts) = self.last_resize_at.lock()
            && ts.is_some_and(|t| t.elapsed().as_millis() < 500)
        {
            return false;
        }
        true
    }

    /// Consume any pending attention signals, returning `true` if the agent asked for
    /// attention since the last call. Both flags are drained every call, and `bells`
    /// gates whether a plain bell counts.
    pub(crate) fn take_attention(&self, bells: BellPolicy) -> bool {
        let notify = self.attention_notify.swap(false, Ordering::AcqRel);
        let bell = self.attention_bell.swap(false, Ordering::AcqRel);
        notify || (bells == BellPolicy::Counts && bell)
    }

    /// Drain and return every captured passthrough sequence, oldest first; the caller
    /// decides which kinds to forward.
    pub(crate) fn take_passthrough(&self) -> Vec<crate::attention::CapturedSeq> {
        self.passthrough
            .lock()
            .map_or_default(|mut ring| ring.drain(..).collect())
    }

    /// How many captured passthrough sequences are buffered. Test support: the ring
    /// push is the LAST step of a reader scan pass, so a non-zero count proves the
    /// reader fully processed the chunk.
    #[cfg(test)]
    pub(crate) fn passthrough_pending(&self) -> usize {
        self.passthrough.lock().map_or(0, |ring| ring.len())
    }

    /// Take every conversation report read since the last call, oldest first, not
    /// yet checked.
    pub(crate) fn take_conversation_reports(&self) -> Vec<crate::conversation::ArrivedReport> {
        self.conversation_reports
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .drain(..)
            .collect()
    }

    /// The most recent `OSC 9;4` progress report, if the agent emitted one; a
    /// non-consuming read, with staleness left to the engine.
    pub(crate) fn progress_report(&self) -> Option<ProgressReport> {
        self.progress.lock().ok().and_then(|slot| *slot)
    }

    /// What this launch's program has told its terminal through `OSC 7501`.
    pub fn program_status(&self) -> crate::program_status::ProgramStatus {
        self.program_status.current()
    }

    /// Whether this launch listens to its program's status: it answers the support
    /// question, and what the program reports may count.
    pub(crate) fn listens_to_status(&self) -> bool {
        self.listens_to_status
    }

    /// [`Self::program_status`] when its generation is no longer `seen`; `None`
    /// copies nothing.
    pub fn program_status_since(&self, seen: u64) -> Option<crate::program_status::ProgramStatus> {
        self.program_status.changed_since(seen)
    }

    /// Whether the child enabled any mouse tracking mode (DECSET 1000/1002/1003), in
    /// which case non-scroll mouse events are forwarded to the PTY rather than
    /// dropped.
    pub fn has_mouse_mode(&self) -> bool {
        self.terminal.lock().is_ok_and(|t| t.has_mouse_mode())
    }

    /// Whether the child asked for MOTION reports (DECSET 1002/1003); a 1000-only
    /// child receives presses and releases alone, exactly as a real terminal would
    /// send.
    pub fn has_mouse_drag_mode(&self) -> bool {
        self.terminal.lock().is_ok_and(|t| t.has_mouse_drag_mode())
    }

    /// Whether the child enabled bracketed paste (DECSET 2004); pasted text is then
    /// wrapped in `ESC[200~` / `ESC[201~`, else written raw.
    pub fn has_bracketed_paste(&self) -> bool {
        self.terminal.lock().is_ok_and(|t| t.has_bracketed_paste())
    }

    /// Whether the child enabled application cursor keys (DECSET 1, DECCKM);
    /// unmodified cursor keys are then sent in the SS3 form rather than CSI.
    pub fn has_app_cursor(&self) -> bool {
        self.terminal.lock().is_ok_and(|t| t.has_app_cursor())
    }

    /// Non-blocking check of the child's exit status, memoized: `Child::try_wait`
    /// reaps the zombie and yields the status exactly once, so caching the first
    /// observation keeps several pollers from stealing it from each other.
    pub fn try_wait(&mut self) -> Option<portable_pty::ExitStatus> {
        if let Some((status, _)) = &self.reaped {
            return Some(status.clone());
        }
        // What the child left running is recorded the moment it is seen to exit,
        // BEFORE the reap: until then its session number still names its session.
        match self.child_exit_unreaped(ExitWait::NoHang) {
            Some(true) => self.fire_leader_exit_hook(),
            Some(false) => return None,
            None => {}
        }
        let pid = self.unreaped_child.swap(0, Ordering::AcqRel);
        let Some(status) = self.child.try_wait().ok().flatten() else {
            self.unreaped_child.store(pid, Ordering::Release);
            return None;
        };
        if let Some(session) = self.process_session {
            crate::process_sessions::note_reaped(session);
        }
        self.reaped = Some((status.clone(), Instant::now()));
        Some(status)
    }

    /// When this client's child was first observed to have exited, or `None` if it
    /// has not been reaped yet. This is the REAP instant, not the moment
    /// [`PtyClient::is_exited`] flips: a caller that needs the output fully ingested
    /// waits for `is_exited` and uses this only to bound that wait.
    pub(crate) fn reaped_at(&self) -> Option<Instant> {
        self.reaped.as_ref().map(|(_, at)| *at)
    }

    /// When the reader thread reached end of input, `Some` exactly when
    /// [`PtyClient::is_exited`] is true. It is the counterpart clock to
    /// [`PtyClient::reaped_at`]: a caller waiting for the exit STATUS after EOF
    /// cannot bound that wait on the reap, since a child that closes its descriptors
    /// and keeps running reaches EOF and is never reapable at all.
    pub(crate) fn exited_at(&self) -> Option<Instant> {
        self.exited_at.get().copied()
    }

    /// The error that ended this PTY's read side, or `None` for a clean end of
    /// input; it tells a child that closed its end apart from one dux could no
    /// longer read.
    pub fn read_error(&self) -> Option<&str> {
        self.read_error.get().map(String::as_str)
    }

    /// How long this child ran, from spawn to the FIRST end-of-run fact, or `None`
    /// while it still runs. The earlier of EOF and the reap is the honest answer:
    /// they arrive in either order and neither implies the other (see
    /// [`crate::engine::REAPED_DRAIN_GRACE`]), so a run that `EOFed` without ever
    /// being reaped still has a duration.
    pub(crate) fn run_duration(&self) -> Option<std::time::Duration> {
        [self.exited_at(), self.reaped_at()]
            .into_iter()
            .flatten()
            .min()
            .map(|end| end.saturating_duration_since(self.spawned_at))
    }

    /// Returns the PID of the shell process spawned in this PTY.
    pub(crate) fn child_process_id(&self) -> Option<u32> {
        self.child.process_id()
    }

    /// Politely ask the child to exit (SIGTERM, then SIGHUP). Signals the child's whole
    /// process group and, when a job-controlled app owns a different foreground group,
    /// that group too; SIGHUP is what an interactive shell, which ignores SIGTERM, answers.
    pub fn terminate(&self) {
        let _ = self.signal_process_groups(rustix::process::Signal::TERM);
        let _ = self.signal_process_groups(rustix::process::Signal::HUP);
    }

    /// Hard-kill the child's whole process group (SIGKILL). A genuine failure
    /// (anything but `ESRCH`) is logged at WARN, because `shutdown_ptys` would
    /// otherwise report a child force-closed while it still runs.
    pub(crate) fn force_terminate(&self) {
        if let Err(err) = self.signal_process_groups(rustix::process::Signal::KILL)
            && err != rustix::io::Errno::SRCH
        {
            logger::warn(&format!(
                "PtyClient::force_terminate: kill_process_group failed: {err}"
            ));
        }
    }

    /// Send `sig` to the child's own process group and, when a job-controlled app runs
    /// in a DIFFERENT foreground group, to that group too: the shell's group alone never
    /// reaches it. Returns the first error (`ESRCH` is benign).
    fn signal_process_groups(&self, sig: rustix::process::Signal) -> Result<(), rustix::io::Errno> {
        self.signal_targets().send(sig)
    }

    /// The process groups [`Self::terminate`] and [`Self::force_terminate`] signal, read
    /// now so the signal can be sent later from another thread; a worktree removal uses
    /// that to look at what runs in the PTY's session before anything is asked to exit.
    pub(crate) fn signal_targets(&self) -> SignalTargets {
        // A reaped child's group id is signalled only while a recorded member
        // still holds it; an empty group's id may name somebody else by now.
        let child_id = self.child_process_id();
        let hold = if child_id.is_some_and(|group| self.child_group_signallable(group)) {
            GroupHold::Held
        } else {
            GroupHold::Refused
        };
        signal_group_targets(child_id, hold, self.foreground_pgid())
    }

    /// The session this PTY's child leads, recorded at spawn.
    pub(crate) fn process_session(&self) -> Option<crate::process_sessions::ProcessSession> {
        self.process_session
    }

    /// The directory this PTY's child was spawned in. See the field docs: it is
    /// the spawn directory, not the live working directory.
    pub fn spawn_dir(&self) -> &Path {
        &self.spawn_dir
    }

    /// Where this terminal ACTUALLY is right now, as a plan carried off the engine
    /// thread; see [`crate::file_drop::WorkingDirectory`] for the order and its
    /// approximations. The foreground group is omitted when it is the shell's own.
    pub(crate) fn working_directory(&self) -> crate::file_drop::WorkingDirectory {
        let shell_pid = self.child_process_id();
        crate::file_drop::WorkingDirectory {
            foreground_pid: self.foreground_pgid().filter(|fg| Some(*fg) != shell_pid),
            shell_pid,
            spawn_dir: self.spawn_dir.clone(),
        }
    }

    /// The PTY's foreground process group id (via `tcgetpgrp` on the master), or
    /// `None` if it cannot be read; it differs from the child's own pid when a
    /// job-controlled app runs in its own group.
    fn foreground_pgid(&self) -> Option<u32> {
        let raw_fd = self.master.as_raw_fd()?;
        foreground_pgid_of_fd(raw_fd)
    }

    /// The name of the foreground process running in this PTY, or `None` if the
    /// shell itself is idle in the foreground.
    pub(crate) fn foreground_process_name(&self) -> Option<String> {
        let raw_fd = self.master.as_raw_fd()?;
        let fg_pid = foreground_pgid_of_fd(raw_fd)?;

        let shell_pid = self.child.process_id()?;
        if fg_pid == shell_pid {
            return None;
        }

        process_name(fg_pid)
    }
}

/// The foreground process group of `fd` via a DIRECT `libc::tcgetpgrp` call, validated
/// by `valid_pgid`. Deliberately not rustix's wrapper: on macOS an orphaned PTY returns
/// 0, which rustix 1.1.4 guards only on Linux before `Pid::from_raw_unchecked`.
fn foreground_pgid_of_fd(raw_fd: std::os::unix::io::RawFd) -> Option<u32> {
    // SAFETY: `tcgetpgrp` only reads from the fd, which the caller owns for
    // the duration of the call; an invalid fd yields -1, which `valid_pgid`
    // rejects.
    let raw = unsafe { libc::tcgetpgrp(raw_fd) };
    valid_pgid(raw)
}

/// Whether a raw `tcgetpgrp` result is a usable process-group id: strictly
/// positive, so zero (macOS's "no foreground process group") and negatives never
/// reach a `Pid`/`NonZero` construction.
fn valid_pgid(raw: libc::pid_t) -> Option<u32> {
    (raw > 0).then_some(raw.cast_unsigned())
}

/// What a batch of bytes written to a PTY represents for the engine's two
/// input-tracking windows: a pointer report is not "Typing", but the repaint it causes
/// must not read as the agent working.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PtyWriteKind {
    /// A genuine keystroke or paste; drives the Typing state and the echo
    /// suppression window ([`crate::engine::Engine::note_pty_input`]).
    Typing,
    /// A forwarded POINTER report the viewer sends because the child has mouse
    /// reporting on. Never Typing, but it makes the child repaint, so it may stamp
    /// the pointer window; see [`PointerReport`] for how long.
    Pointer(PointerReport),
    /// Neither: an empty frame or a FOCUS REPORT (`CSI I` / `CSI O`), which must stamp
    /// nothing, and so does a mouse report dux could not decode.
    Ignored,
}

/// Which pointer gesture a forwarded mouse report encodes; the three suppress the
/// working inference for very different lengths of time.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PointerReport {
    /// One wheel notch (buttons 4..7); the notches keep arriving and the child keeps
    /// repainting, so this arms the long window.
    Wheel,
    /// A button press or release: one discrete act producing one repaint, so this
    /// arms a SHORT window.
    Button,
    /// The pointer moved, with or without a button held (bit 32). Arms NOTHING.
    Motion,
}

/// Classify a batch of bytes written to a PTY: the bytes are written whatever this
/// returns, and only the engine window, if any, depends on it. A batch starting with a
/// mouse report is classified by that report and the rest is not inspected.
pub fn classify_pty_write(bytes: &[u8]) -> PtyWriteKind {
    if bytes.is_empty() || is_focus_report(bytes) {
        return PtyWriteKind::Ignored;
    }
    if !looks_like_mouse_report(bytes) {
        return PtyWriteKind::Typing;
    }
    match decode_mouse_report(bytes) {
        Some(report) => PtyWriteKind::Pointer(report),
        // Truncated or malformed: unmistakably a mouse report, so never Typing, and
        // it suppresses nothing because we do not know what it was.
        None => PtyWriteKind::Ignored,
    }
}

fn is_focus_report(bytes: &[u8]) -> bool {
    bytes == b"\x1b[I" || bytes == b"\x1b[O"
}

/// Whether the batch opens with a mouse-report introducer: SGR/1006 (`CSI < …`) or
/// the legacy X10 form (`CSI M …`); the full decode only runs when this says yes.
fn looks_like_mouse_report(bytes: &[u8]) -> bool {
    bytes.starts_with(b"\x1b[<") || bytes.starts_with(b"\x1b[M")
}

/// Decode a leading mouse report into the gesture it encodes, or `None` if it
/// is truncated or malformed. Pure, total, and panic-free on any input.
pub fn decode_mouse_report(bytes: &[u8]) -> Option<PointerReport> {
    decode_sgr_mouse_report(bytes).or_else(|| decode_legacy_mouse_report(bytes))
}

/// SGR (1006) form: `CSI < cb ; col ; row (M|m)`, where `M` is a press and `m`
/// a release. The coordinates are read only to prove the report is well formed.
fn decode_sgr_mouse_report(bytes: &[u8]) -> Option<PointerReport> {
    let rest = bytes.strip_prefix(b"\x1b[<")?;
    let (cb, rest) = take_decimal(rest)?;
    let (_col, rest) = take_decimal(rest.strip_prefix(b";")?)?;
    let (_row, rest) = take_decimal(rest.strip_prefix(b";")?)?;
    match rest.first() {
        Some(b'M' | b'm') => Some(pointer_from_button_bits(cb)),
        _ => None,
    }
}

/// Legacy X10 form: `CSI M` then exactly three bytes, each biased by 32; a byte
/// under 32 means the report was truncated or corrupted.
fn decode_legacy_mouse_report(bytes: &[u8]) -> Option<PointerReport> {
    let rest = bytes.strip_prefix(b"\x1b[M")?;
    let fields = rest.get(..3)?;
    if fields.iter().any(|b| *b < 32) {
        return None;
    }
    Some(pointer_from_button_bits(u32::from(fields[0] - 32)))
}

/// Read an ASCII decimal number off the front of `bytes`, returning it and the
/// remainder; rejects an empty run and an absurdly long one.
fn take_decimal(bytes: &[u8]) -> Option<(u32, &[u8])> {
    let end = bytes
        .iter()
        .position(|b| !b.is_ascii_digit())
        .unwrap_or(bytes.len());
    if end == 0 || end > 9 {
        return None;
    }
    let value = std::str::from_utf8(&bytes[..end]).ok()?.parse().ok()?;
    Some((value, &bytes[end..]))
}

/// Interpret a report's button field; the bit layout is shared by the SGR and
/// legacy forms (the legacy byte is the same value biased by 32). Bit 5 is MOTION,
/// bit 6 lifts the number into 4..7 (the wheel) and bit 7 into 8..11 (extra
/// buttons), so motion is tested first.
fn pointer_from_button_bits(cb: u32) -> PointerReport {
    const MOTION: u32 = 0x20;
    const WHEEL_RANGE: u32 = 0x40;
    const HIGH_BUTTON_RANGE: u32 = 0x80;
    if cb & MOTION != 0 {
        PointerReport::Motion
    } else if cb & WHEEL_RANGE != 0 && cb & HIGH_BUTTON_RANGE == 0 {
        PointerReport::Wheel
    } else {
        PointerReport::Button
    }
}

impl Drop for PtyClient {
    fn drop(&mut self) {
        // Kill the child's whole process group: descendants inherit the group and the PTY
        // slave, so killing only the child could leave the reader without EOF. A reaped
        // child's group is signalled only while a recorded member holds it.
        if let Some(job) = self.deferred_group_signal() {
            hand_to_reaper(ReaperJob::GroupSignal(job));
        }
        // SIGKILL the child's group and, when a job-controlled app owns a different one,
        // its foreground group too. `ESRCH` means a group already exited; anything else
        // means a kill did not land and the reader join could stall, so it is logged.
        if let Err(err) = self.signal_process_groups(rustix::process::Signal::KILL)
            && err != rustix::io::Errno::SRCH
        {
            logger::debug(&format!(
                "PtyClient::drop: kill_process_group failed: {err}"
            ));
        }
        // The order on every exit path: signal the child, see it exit WITHOUT reaping,
        // record what it left running, then reap. `Child::kill` is never called while the
        // pid is known, because it reaps through its own `try_wait`.
        let reaped = self.reaped.is_some();
        match self.child_to_signal() {
            Some(pid) => {
                let _ = rustix::process::kill_process(pid, rustix::process::Signal::KILL);
                if self.child_exit_unreaped(ExitWait::Block) == Some(true) {
                    self.fire_leader_exit_hook();
                }
            }
            None if reaped => {}
            // No pid to signal or wait on: the library's own kill is the only way to
            // ask the child to exit, and nothing is recorded for an unnamed child.
            None => {
                let _ = self.child.kill();
            }
        }
        self.unreaped_child.store(0, Ordering::Release);
        if !reaped
            && self.child.wait().is_ok()
            && let Some(session) = self.process_session
        {
            crate::process_sessions::note_reaped(session);
        }
        // With the child group dead the slave is released, the master read returns EOF
        // and the reader thread returns. Its join goes to the shared reaper, because end
        // of input needs every holder of the PTY gone and this thread is often the engine.
        if let Some(handle) = self.reader_thread.take() {
            hand_reader_to_reaper(handle, self.process_session.map(|session| session.sid));
        }
        // The child is dead: record what it left running in its session.
        self.fire_leader_exit_hook();
    }
}

/// The process groups a PTY's teardown signals: the child's own, and a
/// job-controlled foreground app's group when it owns the terminal.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct SignalTargets {
    child: Option<u32>,
    foreground: Option<u32>,
}

impl SignalTargets {
    /// Send `sig` to every target group. Returns the first error; `ESRCH` (the
    /// group already went) is benign.
    pub(crate) fn send(&self, sig: rustix::process::Signal) -> Result<(), rustix::io::Errno> {
        let signal_group = |pgid: u32| {
            rustix::process::Pid::from_raw(pgid.cast_signed()).map_or(Ok(()), |group| {
                rustix::process::kill_process_group(group, sig)
            })
        };
        let child_res = self.child.map_or(Ok(()), signal_group);
        let fg_res = self.foreground.map_or(Ok(()), signal_group);
        child_res.and(fg_res)
    }

    /// [`PtyClient::terminate`]'s polite pair, SIGTERM then SIGHUP, sent to
    /// targets read earlier.
    pub(crate) fn terminate(&self) {
        let _ = self.send(rustix::process::Signal::TERM);
        let _ = self.send(rustix::process::Signal::HUP);
    }
}

/// Whether dux's record holds a child's process group id: the one question a
/// reaped child's group signal turns on.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum GroupHold {
    /// The child is not reaped, or a recorded member still holds the group.
    Held,
    /// Nothing recorded holds the group, so its id may name somebody else.
    Refused,
}

/// The groups a teardown signals, from the child's group id, whether that group
/// may be signalled, and the terminal's foreground group. The foreground slot is
/// dropped whenever it names the child's group id, refused or not: one id is one
/// group, so the refusal covers both slots.
fn signal_group_targets(
    child_id: Option<u32>,
    hold: GroupHold,
    foreground: Option<u32>,
) -> SignalTargets {
    let child = child_id.filter(|_| hold == GroupHold::Held);
    SignalTargets {
        child,
        foreground: foreground.filter(|fg| Some(*fg) != child_id),
    }
}

/// A reader thread whose client was dropped, for the reaper to join.
struct ReaderToJoin {
    handle: thread::JoinHandle<()>,
    sid: Option<u32>,
}

/// A reaped child's group signal, judged once its session's record lands.
struct DeferredGroupSignal {
    registry: crate::process_sessions::AgentProcessRegistry,
    session: crate::process_sessions::ProcessSession,
    group: u32,
    members: RecordedMembers,
}

/// Work a dropped client leaves for the shared reaper.
enum ReaperJob {
    Reader(ReaderToJoin),
    GroupSignal(DeferredGroupSignal),
}

/// How a reaped child's group signal is decided at the client's drop.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum GroupPlan {
    /// Its record has landed (or there is none to wait for): judge it now.
    Now,
    /// Its record is still being written: judge it once it lands.
    Deferred,
}

/// Where the record of what a session left running stands.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Recording {
    /// Still being written.
    InFlight,
    /// Written, or there is none to wait for.
    Landed,
}

/// Pure: a record still in flight defers the judgement; a landed one does not.
fn reaped_group_plan(recording: Recording) -> GroupPlan {
    match recording {
        Recording::InFlight => GroupPlan::Deferred,
        Recording::Landed => GroupPlan::Now,
    }
}

/// Pure: whether a deferred group signal is sent, once its wait is over. The
/// record must have landed, since nothing else can vouch for the group id, and a
/// recorded member must still hold the group.
fn deferred_group_kill(recording: Recording, reserved: impl FnOnce() -> bool) -> bool {
    recording == Recording::Landed && reserved()
}

/// Run one deferred group signal (on the reaper): wait, bounded by
/// [`crate::process_sessions::RECORDING_WAIT`], for the session's record,
/// then SIGKILL the group only while a recorded member holds it.
fn run_deferred_group_signal(job: &DeferredGroupSignal) {
    job.registry
        .wait_for_recordings(&[job.session], crate::process_sessions::RECORDING_WAIT);
    let landed = !job.registry.recording_in_flight(job.session);
    if !landed {
        logger::warn(&format!(
            "the record of what session {} left running was still being written after {} \
             seconds, so its process group was not signalled",
            job.session.sid,
            crate::process_sessions::RECORDING_WAIT.as_secs()
        ));
    }
    let recording = if landed {
        Recording::Landed
    } else {
        Recording::InFlight
    };
    let kill = deferred_group_kill(recording, || {
        crate::process_sessions::group_reserved_by(
            job.group,
            &(job.members)(),
            &crate::process_sessions::member_state,
        )
    });
    if kill && let Some(group) = rustix::process::Pid::from_raw(job.group.cast_signed()) {
        let _ = rustix::process::kill_process_group(group, rustix::process::Signal::KILL);
    }
}

/// The one reaper thread every dropped client's leftovers are handed to,
/// started on first use.
static READER_REAPER: std::sync::LazyLock<Option<std::sync::mpsc::Sender<ReaperJob>>> =
    std::sync::LazyLock::new(|| {
        let (tx, rx) = std::sync::mpsc::channel::<ReaperJob>();
        thread::Builder::new()
            .name("pty-reader-reaper".to_string())
            .spawn(move || {
                while let Ok(job) = rx.recv() {
                    match job {
                        ReaperJob::Reader(reader) => join_reader_bounded(reader),
                        ReaperJob::GroupSignal(signal) => run_deferred_group_signal(&signal),
                    }
                }
            })
            .ok()
            .map(|_| tx)
    });

/// Hand a dropped client's leftovers to the reaper. Returns at once.
fn hand_to_reaper(job: ReaperJob) {
    if let Some(tx) = READER_REAPER.as_ref() {
        let _ = tx.send(job);
    }
}

/// Hand a dropped client's reader thread to the reaper. If the reaper could not
/// start, the thread finishes on its own once the last holder of its terminal goes.
fn hand_reader_to_reaper(handle: thread::JoinHandle<()>, sid: Option<u32>) {
    hand_to_reaper(ReaperJob::Reader(ReaderToJoin { handle, sid }));
}

/// Join one reader, waiting at most [`READER_JOIN_BOUND`].
fn join_reader_bounded(reader: ReaderToJoin) {
    let deadline = Instant::now() + READER_JOIN_BOUND;
    while !reader.handle.is_finished() && Instant::now() < deadline {
        thread::sleep(Duration::from_millis(5));
    }
    if reader.handle.is_finished() {
        let _ = reader.handle.join();
    } else {
        logger::info(&format!(
            "something a closed terminal's child started still holds its terminal open \
             (session {}), so its reader thread was left to finish on its own",
            reader
                .sid
                .map_or_else(|| "unknown".to_string(), |sid| sid.to_string()),
        ));
    }
}

/// How long the reaper waits for a dropped [`PtyClient`]'s reader thread. A background
/// job the group kill cannot reach keeps the PTY open while it runs, so past this bound
/// the thread is detached and logged, and ends when the last holder goes.
pub(crate) const READER_JOIN_BOUND: Duration = Duration::from_millis(250);

/// Resolve a process name from its PID without starting a process; the engine asks
/// this for every terminal on each foreground refresh, so it must stay bounded. On
/// Linux it reads `/proc/{pid}/comm`.
#[cfg(not(target_os = "macos"))]
fn process_name(pid: u32) -> Option<String> {
    let name = std::fs::read_to_string(format!("/proc/{pid}/comm")).ok()?;
    let trimmed = name.trim();
    (!trimmed.is_empty()).then(|| trimmed.to_string())
}

/// Resolve a process name from its PID without starting a process; the engine asks
/// this for every terminal on each foreground refresh, so it must stay bounded. On
/// macOS (no `/proc`) it asks libproc for the name the kernel records at exec.
#[cfg(target_os = "macos")]
fn process_name(pid: u32) -> Option<String> {
    let pid = libc::c_int::try_from(pid).ok()?;
    // The kernel's longest process name is 2 * MAXCOMLEN (32) bytes.
    let mut buffer = [0u8; 64];
    let size = u32::try_from(buffer.len()).ok()?;
    // SAFETY: `proc_name` writes at most `size` bytes into `buffer`, which is
    // that long and lives for the call, and returns how many it wrote.
    let written = unsafe { libc::proc_name(pid, buffer.as_mut_ptr().cast(), size) };
    let written = usize::try_from(written).ok().filter(|&n| n > 0)?;
    let name = String::from_utf8_lossy(buffer.get(..written)?);
    let trimmed = name.trim_end_matches('\0').trim();
    (!trimmed.is_empty()).then(|| trimmed.to_string())
}

struct TerminalState {
    term: Term<EventProxy>,
    parser: Processor<StdSyncHandler>,
    event_proxy: EventProxy,
    rows: u16,
    cols: u16,
    /// Fingerprint of the ACTIVE AREA's content at the last `take_content_change` call;
    /// only what the child actually rendered counts as output, so status sequences and
    /// colour queries never read as activity. `None` until the first check.
    last_content_hash: Option<u64>,
    /// The child's scrolling region, tracked by a second parser over the same bytes;
    /// `Term` keeps its copy in a private field, so this is the only way to read it
    /// back out for a reconnect repaint.
    scroll_region: ScrollRegionTracker,
}

impl TerminalState {
    fn new(rows: u16, cols: u16, scrollback_lines: usize) -> Self {
        Self::with_scrollback(rows, cols, scrollback_lines)
    }

    fn with_scrollback(rows: u16, cols: u16, scrollback: usize) -> Self {
        let event_proxy = EventProxy::new();
        let dimensions = TerminalDimensions::new(rows, cols);
        let config = Config {
            scrolling_history: scrollback,
            // dux never offers Kitty keys to a child, which receives classic keys from
            // every surface; with this off the emulator ignores every push, pop and
            // set, so its eviction panic at maximum stack depth is unreachable.
            kitty_keyboard: false,
            ..Config::default()
        };
        Self {
            term: Term::new(config, &dimensions, event_proxy.clone()),
            parser: Processor::new(),
            event_proxy,
            rows,
            cols,
            last_content_hash: None,
            scroll_region: ScrollRegionTracker::new(rows, cols),
        }
    }

    /// Whether the ACTIVE AREA's content changed since the last call (real output), as
    /// opposed to non-rendering bytes: it fingerprints the rendered characters,
    /// cursor-independent. The active area rather than the DISPLAYED viewport, so
    /// scrolling into history does not read as the agent going idle.
    fn take_content_change(&mut self) -> bool {
        use std::hash::{Hash, Hasher};
        // Hashing the active area's lines in a fixed order captures content AND
        // layout: a spinner glyph, a new line or a scroll changes the sequence,
        // while a cursor-only move or a status write leaves it identical.
        let mut hasher = std::collections::hash_map::DefaultHasher::new();
        let screen_lines = crate::numeric::grid_i32(self.term.screen_lines());
        for line in 0..screen_lines {
            for cell in &self.term.grid()[Line(line)] {
                cell.c.hash(&mut hasher);
            }
        }
        let hash = hasher.finish();
        let changed = self.last_content_hash != Some(hash);
        self.last_content_hash = Some(hash);
        changed
    }

    #[cfg(test)]
    fn process(&mut self, data: &[u8]) -> Vec<u8> {
        self.process_answering(data, &[])
    }

    /// Parse `data` and return the replies owed, each owed answer placed after
    /// the bytes before its offset, among the emulator's own replies.
    fn process_answering(&mut self, data: &[u8], answers: &[OwedAnswer]) -> Vec<u8> {
        let mut parsed = 0;
        for answer in answers {
            let end = answer.after.clamp(parsed, data.len());
            self.parser.advance(&mut self.term, &data[parsed..end]);
            self.event_proxy
                .push(PendingReply::Bytes(answer.bytes.clone()));
            parsed = end;
        }
        self.parser.advance(&mut self.term, &data[parsed..]);
        self.clamp_display_offset_to_history();
        // The same bytes, through a second parser that watches only the scrolling
        // region. Both parsers keep their own sync buffer, but every release is a
        // pure function of the bytes (the ESU sequence or a full buffer; dux never
        // calls `Processor::stop_sync`), so they stay in lockstep.
        self.scroll_region.advance(data);
        // Resolve every reply in the order its query arrived: a child that fences a
        // colour query with a cursor report reads the first reply to decide the query
        // was understood, so the order is part of the answer.
        let mut replies = Vec::new();
        for reply in self.event_proxy.take_pending() {
            match reply {
                PendingReply::Bytes(bytes) => replies.extend_from_slice(&bytes),
                PendingReply::Color { index, formatter } => {
                    let rgb = resolve_color_request_rgb(index, self.term.colors());
                    replies.extend_from_slice(formatter(rgb).as_bytes());
                }
            }
        }
        replies
    }

    /// Workaround for `alacritty_terminal` 0.26.0: `Grid::scroll_up` clamps the bumped
    /// display offset to the scrollback capacity rather than the history size, so a
    /// top-margin region scrolled while the user is scrolled back walks the offset past
    /// history and the next render panics. `Scroll::Delta(0)` re-clamps it; drop this
    /// once the crate clamps to history size.
    fn clamp_display_offset_to_history(&mut self) {
        if self.term.grid().display_offset() > self.term.grid().history_size() {
            self.term.scroll_display(Scroll::Delta(0));
        }
    }

    fn has_visible_output(&self) -> bool {
        self.term
            .renderable_content()
            .display_iter
            .any(|indexed| !indexed.cell.c.is_whitespace())
    }

    /// Count the number of distinct viewport rows that contain at least one
    /// non-whitespace character.
    fn visible_line_count(&self) -> usize {
        let mut seen_rows = std::collections::HashSet::new();
        for indexed in self.term.renderable_content().display_iter {
            if !indexed.cell.c.is_whitespace() {
                seen_rows.insert(indexed.point.line.0);
            }
        }
        seen_rows.len()
    }

    /// Whether the grid holds any readable text: a non-whitespace character in a cell of
    /// the ACTIVE screen or its scrollback, so a child that only cleared the screen and
    /// quit answers `false`. On the alternate screen the active screen is the whole answer.
    fn has_readable_output(&self) -> bool {
        let grid = self.term.grid();
        (grid.topmost_line().0..=grid.bottommost_line().0).any(|line| {
            grid[Line(line)]
                .into_iter()
                .any(|cell| !cell.c.is_whitespace() && !cell.c.is_control())
        })
    }

    /// Returns `true` if the terminal has no scrollback and at most `threshold`
    /// visible lines with content; detects a failed `--continue` that printed a short
    /// error.
    fn has_minimal_output(&self, threshold: usize) -> bool {
        self.term.grid().history_size() == 0 && self.visible_line_count() <= threshold
    }

    fn visible_text_excerpt(&self, max_lines: usize) -> String {
        let mut rows = vec![String::new(); usize::from(self.rows)];
        for indexed in self.term.renderable_content().display_iter {
            let Ok(row) = usize::try_from(indexed.point.line.0) else {
                continue;
            };
            let Some(line) = rows.get_mut(row) else {
                continue;
            };
            while line.chars().count() < indexed.point.column.0 {
                line.push(' ');
            }
            line.push(indexed.cell.c);
        }

        rows.into_iter()
            .map(|line| line.trim_end().to_string())
            .filter(|line| !line.trim().is_empty())
            .take(max_lines)
            .collect::<Vec<_>>()
            .join("\n")
    }

    /// Whether the child enabled any mouse tracking mode (DECSET 1000/1002/1003).
    fn has_mouse_mode(&self) -> bool {
        self.term.mode().intersects(TermMode::MOUSE_MODE)
    }

    /// Whether the child asked for MOTION reports (DECSET 1002 button-drag or 1003
    /// any-motion); a 1000-only child gets presses and releases but no motion.
    fn has_mouse_drag_mode(&self) -> bool {
        self.term
            .mode()
            .intersects(TermMode::MOUSE_DRAG | TermMode::MOUSE_MOTION)
    }

    /// Whether the child switched to the alternate screen buffer (DECSET 1049),
    /// where full-screen TUIs draw and no scrollback accumulates.
    fn is_alt_screen(&self) -> bool {
        self.term.mode().contains(TermMode::ALT_SCREEN)
    }

    /// Whether the child enabled bracketed paste (DECSET 2004), in which case pasted
    /// text is wrapped in `ESC[200~` / `ESC[201~`.
    fn has_bracketed_paste(&self) -> bool {
        self.term.mode().contains(TermMode::BRACKETED_PASTE)
    }

    /// Whether the child enabled application cursor keys (DECSET 1, DECCKM), in which
    /// case unmodified cursor keys go in the SS3 form rather than CSI.
    fn has_app_cursor(&self) -> bool {
        self.term.mode().contains(TermMode::APP_CURSOR)
    }

    fn snapshot(&self) -> TerminalSnapshot {
        let mut snap = TerminalSnapshot::empty();
        self.snapshot_into(&mut snap, crate::pty::Hyperlinks::Collect);
        snap
    }

    /// Fill `target` with the current terminal viewport, reusing its `cells`
    /// allocation; with `links` off, no cell carries a hyperlink.
    fn snapshot_into(&self, target: &mut TerminalSnapshot, links: Hyperlinks) {
        let collect_links = links == Hyperlinks::Collect;
        let renderable = self.term.renderable_content();
        let display_offset = renderable.display_offset;
        let history_size = self.term.grid().history_size();
        let colors = renderable.colors;
        let cursor = if renderable.cursor.shape == CursorShape::Hidden {
            None
        } else {
            term::point_to_viewport(display_offset, renderable.cursor.point).map(|point| {
                SnapshotCursor {
                    row: crate::numeric::grid_u16(point.line),
                    col: crate::numeric::grid_u16(point.column.0),
                }
            })
        };

        target.cells.clear();
        target.links.clear();
        // Per-call side index (URI -> index into `target.links`) so interning a wide
        // run of links stays O(1) rather than quadratic; rebuilt with `target.links`.
        let mut link_index: std::collections::HashMap<String, u16> =
            std::collections::HashMap::new();
        for indexed in renderable.display_iter {
            let cell = indexed.cell;
            if cell
                .flags
                .intersects(Flags::WIDE_CHAR_SPACER | Flags::LEADING_WIDE_CHAR_SPACER)
            {
                continue;
            }

            let Some(point) = term::point_to_viewport(display_offset, indexed.point) else {
                continue;
            };

            let mut symbol = CompactString::new("");
            symbol.push(cell.c);
            if let Some(zerowidth) = cell.zerowidth() {
                for ch in zerowidth {
                    symbol.push(*ch);
                }
            }

            // Intern this cell's OSC 8 hyperlink, deduplicated so a link spanning many
            // cells stores its URI once. Gates: hyperlinks on, a forwardable scheme, and
            // the [`MAX_SNAPSHOT_LINKS`] cap; a cell failing any is plain text, no slot.
            let link = if collect_links {
                cell.hyperlink().and_then(|hyperlink| {
                    let uri = hyperlink.uri();
                    if !is_forwardable_link_uri(uri) {
                        return None;
                    }
                    if let Some(idx) = link_index.get(uri) {
                        return Some(*idx);
                    }
                    if target.links.len() >= MAX_SNAPSHOT_LINKS {
                        return None;
                    }
                    let idx = u16::try_from(target.links.len()).ok()?;
                    target.links.push(uri.to_string());
                    link_index.insert(uri.to_string(), idx);
                    Some(idx)
                })
            } else {
                None
            };

            target.cells.push(SnapshotCell {
                row: crate::numeric::grid_u16(point.line),
                col: crate::numeric::grid_u16(point.column.0),
                symbol,
                fg: convert_terminal_color(cell.fg, colors),
                bg: convert_terminal_color(cell.bg, colors),
                modifier: cell_modifier(cell),
                link,
            });
        }

        target.rows = self.rows;
        target.cols = self.cols;
        target.scrollback_offset = display_offset;
        target.scrollback_total = history_size;
        target.cursor = cursor;
    }

    /// Build an ANSI replay of the terminal including scrollback history, so a
    /// (re)connecting client's scroll buffer matches the grid. On the alternate screen
    /// there is no scrollback, so this is the viewport-only repaint; on the main screen
    /// printing the grid as a line stream is the only way to fill a scrollback over bytes.
    fn reconnect_repaint(&self) -> Vec<u8> {
        if self.is_alt_screen() {
            self.reconnect_alt_screen_repaint()
        } else {
            self.reconnect_main_screen_repaint()
        }
    }

    fn reconnect_alt_screen_repaint(&self) -> Vec<u8> {
        let snapshot = self.snapshot();
        let mut out = synthesize_repaint(
            &snapshot,
            ScreenBuffer::Alternate,
            self.scroll_region.region(),
        );
        // A hidden cursor is absent from the snapshot but still has a position
        // that relative movement and output resume from.
        if snapshot.cursor.is_none() {
            let renderable = self.term.renderable_content();
            if let Some(point) =
                term::point_to_viewport(renderable.display_offset, renderable.cursor.point)
            {
                out.extend_from_slice(
                    format!("\x1b[{};{}H", point.line + 1, point.column.0 + 1).as_bytes(),
                );
            }
        }
        out.extend_from_slice(mode_restore_sequence(*self.term.mode()).as_bytes());
        out.extend_from_slice(
            cursor_and_palette_restore_sequence(self.term.cursor_style(), self.term.colors())
                .as_bytes(),
        );
        out
    }

    fn reconnect_main_screen_repaint(&self) -> Vec<u8> {
        let renderable = self.term.renderable_content();
        let colors = renderable.colors;
        // The replay rebuilds the buffer ending at the live bottom, so the cursor maps as
        // if the grid were NOT scrolled back. A hidden cursor is still positioned;
        // whether it is DRAWN is `?25`, restored separately.
        let cursor = term::point_to_viewport(0, renderable.cursor.point);

        let grid = self.term.grid();
        let cols = grid.columns();
        let full_top = grid.topmost_line().0;
        let bottom = grid.bottommost_line().0;
        // Bound the replay so a large scrollback cannot build an enormous buffer under
        // the terminal lock; when it trips, the most recent lines are kept.
        let top = clamp_replay_top(full_top, bottom);
        if top != full_top {
            logger::debug(&format!(
                "reconnect replay truncated scrollback from {} to {} lines (cap {})",
                bottom - full_top + 1,
                bottom - top + 1,
                MAX_RECONNECT_REPLAY_LINES,
            ));
        }

        // Pre-size to history+screen rows so a large scrollback doesn't reallocate
        // repeatedly while we hold the terminal lock.
        let est_rows = usize::try_from(bottom - top + 1).unwrap_or(0);
        let mut out = String::with_capacity(est_rows * (cols + 2) + 32);
        // Autowrap on so soft-wrapped rows rebuild, the whole-screen region (a replayed
        // line only reaches the client's scrollback when the region starts at the first
        // row), a cleared screen and saved scrollback (3J), a homed cursor, origin off.
        out.push_str("\x1b[?1049l\x1b[?7h\x1b[?6l\x1b[r\x1b[2J\x1b[3J\x1b[H");

        let mut last_style: Option<(CellColor, CellColor, CellModifier)> = None;
        // A soft-wrapped row is replayed at full width with no line break, so the
        // client's autowrap re-creates the wrap; `\r\n` is for genuine breaks only.
        let mut prev_wrapped = false;
        for line in top..=bottom {
            let row = &grid[Line(line)];
            let wrapped = cols > 0 && row[Column(cols - 1)].flags.contains(Flags::WRAPLINE);
            if line != top && !prev_wrapped {
                // Reset SGR before a hard line break with a non-default background
                // active: the scroll a `\r\n` causes fills the new row with the CURRENT
                // background. Soft-wrapped rows skip it so a background spans the wrap.
                if matches!(last_style, Some((_, bg, _)) if bg != CellColor::Reset) {
                    out.push_str("\x1b[0m");
                    last_style = None;
                }
                out.push_str("\r\n");
            }
            let end = if wrapped {
                RowEnd::SoftWrapped
            } else {
                RowEnd::Ends
            };
            for c in 0..row_emit_width(&row[..], cols, end) {
                push_replay_cell(&mut out, &row[Column(c)], colors, &mut last_style);
            }
            prev_wrapped = wrapped;
        }

        out.push_str("\x1b[0m");
        // The region goes back after the printing that needed the whole screen and
        // before the cursor, because setting a region homes the cursor.
        out.push_str(&self.scroll_region.region().decstbm_sequence());
        if let Some(point) = cursor {
            let _ = write!(out, "\x1b[{};{}H", point.line + 1, point.column.0 + 1);
        }
        // Last, so the `?7h` this replay forced on is put back to whatever the child
        // has, alongside its other private modes.
        out.push_str(&mode_restore_sequence(*self.term.mode()));
        out.push_str(&cursor_and_palette_restore_sequence(
            self.term.cursor_style(),
            self.term.colors(),
        ));
        out.into_bytes()
    }

    fn scrollback_offset(&self) -> usize {
        self.term.grid().display_offset()
    }

    fn scroll(&mut self, direction: ScrollDirection, amount: usize) {
        let delta = match direction {
            ScrollDirection::Up => crate::numeric::grid_i32(amount),
            ScrollDirection::Down => -crate::numeric::grid_i32(amount),
        };
        self.term.scroll_display(Scroll::Delta(delta));
    }

    fn set_scrollback(&mut self, rows: usize) {
        let current = self.term.grid().display_offset();
        let target = rows.min(self.term.grid().history_size());
        let delta = crate::numeric::grid_i32(target) - crate::numeric::grid_i32(current);
        self.term.scroll_display(Scroll::Delta(delta));
    }

    fn resize(&mut self, rows: u16, cols: u16) {
        self.rows = rows;
        self.cols = cols;
        self.term.resize(TerminalDimensions::new(rows, cols));
        // A resize widens the engine's region back to the whole screen at the new
        // height; follow it, or the tracker reports margins the child no longer has.
        // Both dimensions go across because the engine skips a no-change resize.
        self.scroll_region.resize(rows, cols);
    }
}

#[derive(Clone)]
struct EventProxy {
    pending: Arc<Mutex<Vec<PendingReply>>>,
}

impl EventProxy {
    fn new() -> Self {
        Self {
            pending: Arc::new(Mutex::new(Vec::new())),
        }
    }

    fn push(&self, reply: PendingReply) {
        if let Ok(mut pending) = self.pending.lock() {
            pending.push(reply);
        }
    }

    fn take_pending(&self) -> Vec<PendingReply> {
        self.pending
            .lock()
            .map_or_default(|mut pending| std::mem::take(&mut *pending))
    }
}

impl EventListener for EventProxy {
    fn send_event(&self, event: Event) {
        match event {
            Event::PtyWrite(text) => self.push(PendingReply::Bytes(text.into_bytes())),
            // The terminal ding is deliberately NOT handled here: the reader loop's
            // raw-byte `AttentionScanner` is the single bell-detection path, and taking
            // it from both places would arm the flag twice for one ding.
            Event::ColorRequest(index, formatter) => {
                self.push(PendingReply::Color { index, formatter });
            }
            // `Event::TextAreaSizeRequest` (the child's `CSI 14 t`, in pixels) is
            // deliberately NOT answered: this emulator is headless, and the reply the
            // formatter can build (`CSI 4 ; 0 ; 0 t`) is a measurement of zero rather
            // than "unknown". The cell-size query (`CSI 16 t`) is equally unanswered;
            // the character-cell form (`CSI 18 t`) is held and answered through
            // `PtyWrite`.
            _ => {}
        }
    }
}

type ColorRequestFormatter = Arc<dyn Fn(Rgb) -> String + Sync + Send + 'static>;

/// One reply the emulator owes the child, queued in the order its query was parsed:
/// a colour reply resolved after the fact still leaves in its query's place.
enum PendingReply {
    /// A reply the emulator formatted itself (a cursor report, status report).
    Bytes(Vec<u8>),
    /// A colour query, answered from the palette once the chunk is parsed, because
    /// the emulator cannot be read while it is still parsing.
    Color {
        index: usize,
        formatter: ColorRequestFormatter,
    },
}

struct TerminalDimensions {
    rows: usize,
    cols: usize,
}

impl TerminalDimensions {
    fn new(rows: u16, cols: u16) -> Self {
        Self {
            rows: usize::from(rows),
            cols: usize::from(cols),
        }
    }
}

impl Dimensions for TerminalDimensions {
    fn total_lines(&self) -> usize {
        self.rows
    }

    fn screen_lines(&self) -> usize {
        self.rows
    }

    fn columns(&self) -> usize {
        self.cols
    }
}

/// Whether a grid row soft-wraps onto the next one.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum RowEnd {
    /// The row wraps onto the next.
    SoftWrapped,
    /// The row ends here.
    Ends,
}

/// How many of a row's columns the reconnect replay prints: a soft-wrapped row keeps
/// its full width so the client's autowrap fires at the right column, any other row
/// is right-trimmed to its last non-empty cell. A colored space is not empty, so a
/// visible trailing block survives the trim.
fn row_emit_width(cells: &[Cell], cols: usize, end: RowEnd) -> usize {
    if end == RowEnd::SoftWrapped {
        return cols;
    }
    cells[..cols]
        .iter()
        .rposition(|cell| !cell.is_empty())
        .map_or(0, |last| last + 1)
}

/// Write one cell into the reconnect replay, emitting an SGR change only when
/// this cell's style differs from the last one written.
fn push_replay_cell(
    out: &mut String,
    cell: &Cell,
    palette: &alacritty_terminal::term::color::Colors,
    last_style: &mut Option<(CellColor, CellColor, CellModifier)>,
) {
    // The trailing spacer of a wide char carries no glyph; the wide char itself
    // (at the previous column) holds the symbol.
    if cell
        .flags
        .intersects(Flags::WIDE_CHAR_SPACER | Flags::LEADING_WIDE_CHAR_SPACER)
    {
        return;
    }
    let fg = convert_terminal_color(cell.fg, palette);
    let bg = convert_terminal_color(cell.bg, palette);
    let modifier = cell_modifier(cell);
    let style = (fg, bg, modifier);
    if *last_style != Some(style) {
        out.push_str("\x1b[0m");
        out.push_str(&sgr_sequence(fg, bg, modifier));
        *last_style = Some(style);
    }
    // A tab cell stores '\t' as a one-column anchor; emitting it raw would make the
    // client jump columns, so every C0 control goes out as a space.
    out.push(if cell.c < ' ' { ' ' } else { cell.c });
    if let Some(zerowidth) = cell.zerowidth() {
        for ch in zerowidth {
            out.push(*ch);
        }
    }
}

/// Translate an alacritty cell's style flags into our serializable
/// `CellModifier`. Shared by the per-frame snapshot and the reconnect repaint.
fn cell_modifier(cell: &Cell) -> CellModifier {
    let mut modifier = CellModifier::default();
    if cell.flags.contains(Flags::BOLD) {
        modifier.insert(CellModifier::BOLD);
    }
    if cell.flags.contains(Flags::ITALIC) {
        modifier.insert(CellModifier::ITALIC);
    }
    if cell.flags.intersects(Flags::ALL_UNDERLINES) {
        modifier.insert(CellModifier::UNDERLINED);
    }
    if cell.flags.contains(Flags::INVERSE) {
        modifier.insert(CellModifier::REVERSED);
    }
    if cell.flags.contains(Flags::DIM) {
        modifier.insert(CellModifier::DIM);
    }
    if cell.flags.contains(Flags::STRIKEOUT) {
        modifier.insert(CellModifier::CROSSED_OUT);
    }
    modifier
}

fn convert_terminal_color(
    color: TermColor,
    palette: &alacritty_terminal::term::color::Colors,
) -> CellColor {
    match color {
        TermColor::Spec(Rgb { r, g, b }) => CellColor::Rgb(r, g, b),
        TermColor::Indexed(index) => palette[usize::from(index)]
            .map_or(CellColor::Indexed(index), |rgb| {
                CellColor::Rgb(rgb.r, rgb.g, rgb.b)
            }),
        TermColor::Named(named) => palette[named].map_or_else(
            || named_color_to_tui(named),
            |rgb| CellColor::Rgb(rgb.r, rgb.g, rgb.b),
        ),
    }
}

fn named_color_to_tui(color: NamedColor) -> CellColor {
    match color {
        NamedColor::Red | NamedColor::DimRed => CellColor::Indexed(1),
        NamedColor::Green | NamedColor::DimGreen => CellColor::Indexed(2),
        NamedColor::Yellow | NamedColor::DimYellow => CellColor::Indexed(3),
        NamedColor::Blue | NamedColor::DimBlue => CellColor::Indexed(4),
        NamedColor::Magenta | NamedColor::DimMagenta => CellColor::Indexed(5),
        NamedColor::Cyan | NamedColor::DimCyan => CellColor::Indexed(6),
        NamedColor::White | NamedColor::DimWhite => CellColor::Indexed(7),
        NamedColor::BrightBlack => CellColor::Indexed(8),
        NamedColor::BrightRed => CellColor::Indexed(9),
        NamedColor::BrightGreen => CellColor::Indexed(10),
        NamedColor::BrightYellow => CellColor::Indexed(11),
        NamedColor::BrightBlue => CellColor::Indexed(12),
        NamedColor::BrightMagenta => CellColor::Indexed(13),
        NamedColor::BrightCyan => CellColor::Indexed(14),
        NamedColor::BrightWhite => CellColor::Indexed(15),
        NamedColor::Black | NamedColor::DimBlack => CellColor::Indexed(0),
        NamedColor::Foreground
        | NamedColor::Background
        | NamedColor::Cursor
        | NamedColor::BrightForeground
        | NamedColor::DimForeground => CellColor::Reset,
    }
}

/// The optional spawn inputs for [`PtyClient::spawn_with_env_opts`], borrowed so the
/// common `spawn_with_env` path can pass a temporary empty identity.
#[derive(Clone, Copy)]
pub(crate) struct PtySpawnOptions<'a> {
    /// The caller's `[env]` overrides, applied last so a user value always wins.
    pub env: &'a [(String, String)],
    /// Whether the reader loop runs the attention/passthrough scanner (agents:
    /// true; companion shells: false).
    pub(crate) track_agent_signals: bool,
    /// The CLI whose conversation reports the scanner also reads: only a launch
    /// whose conversation dux tracks has one.
    pub(crate) conversation_reports_of: Option<crate::known_cli::KnownCli>,
    /// Whether the launch listens to its program's status: its `OSC 7501` support
    /// question is answered and its reports may count. Never a companion terminal.
    pub(crate) answers_status_question: bool,
    /// The terminal-identity env mutation to apply before the caller env.
    pub identity: &'a crate::term_identity::TerminalIdentity,
    /// What an agent's CLI may inherit; `None` for a companion shell, which gets
    /// everything.
    pub agent_environment: Option<&'a crate::agent_environment::AgentEnvironment>,
}

/// Apply a resolved terminal identity to a spawn command: remove first, then set. A
/// `remove` entry ending in `*` scrubs every inherited variable with that prefix,
/// expanded against the real environment since `env_remove` takes a concrete name.
fn apply_identity_env(cmd: &mut CommandBuilder, identity: &crate::term_identity::TerminalIdentity) {
    // Snapshot the ambient environment and pass it to the pure helper, which keeps the
    // prefix scrub testable without mutating the process-wide environment.
    let ambient: Vec<(std::ffi::OsString, std::ffi::OsString)> = env::vars_os().collect();
    apply_identity_env_with(cmd, identity, &ambient);
}

/// The pure core of [`apply_identity_env`]: apply `identity` against an explicit
/// `ambient` snapshot, so a test never touches the process environment.
fn apply_identity_env_with(
    cmd: &mut CommandBuilder,
    identity: &crate::term_identity::TerminalIdentity,
    ambient: &[(std::ffi::OsString, std::ffi::OsString)],
) {
    for name in &identity.remove {
        if let Some(prefix) = name.strip_suffix('*') {
            for (key, _) in ambient {
                if let Some(key) = key.to_str()
                    && key.starts_with(prefix)
                {
                    cmd.env_remove(key);
                }
            }
        } else {
            cmd.env_remove(name);
        }
    }
    for (name, value) in &identity.set {
        cmd.env(name, value);
    }
}

fn apply_terminal_env(cmd: &mut CommandBuilder) {
    apply_terminal_env_from_parent(
        cmd,
        env::var_os("TERM").as_deref(),
        env::var_os("COLORTERM").as_deref(),
    );
}

fn apply_terminal_env_from_parent(
    cmd: &mut CommandBuilder,
    parent_term: Option<&OsStr>,
    parent_colorterm: Option<&OsStr>,
) {
    let term = resolve_term_from_parent(parent_term);
    cmd.env("TERM", term);

    if let Some(colorterm) = parent_colorterm.filter(|value| !value.is_empty()) {
        cmd.env("COLORTERM", colorterm);
    }
}

fn resolve_term_from_parent(parent_term: Option<&OsStr>) -> String {
    let Some(parent_term) = parent_term else {
        return "xterm-256color".to_string();
    };

    let candidate = parent_term.to_string_lossy().trim().to_string();
    if candidate.is_empty() {
        return "xterm-256color".to_string();
    }

    let normalized = candidate.to_ascii_lowercase();
    if normalized == "dumb" {
        return "xterm-256color".to_string();
    }

    if term_supports_extended_color(&normalized) {
        return candidate;
    }

    "xterm-256color".to_string()
}

fn term_supports_extended_color(term: &str) -> bool {
    term.contains("256color")
        || term.contains("kitty")
        || term.contains("wezterm")
        || term.contains("alacritty")
        || term.contains("ghostty")
        || term.contains("foot")
        || term.contains("tmux")
        || term.contains("screen")
}

fn resolve_color_request_rgb(
    index: usize,
    palette: &alacritty_terminal::term::color::Colors,
) -> Rgb {
    (index < alacritty_terminal::term::color::COUNT)
        .then(|| palette[index])
        .flatten()
        .or_else(|| default_palette_rgb(index))
        .unwrap_or(Rgb {
            r: 0x00,
            g: 0x00,
            b: 0x00,
        })
}

fn default_palette_rgb(index: usize) -> Option<Rgb> {
    match index {
        0 => Some(rgb(0x00, 0x00, 0x00)),
        1 => Some(rgb(0xcd, 0x00, 0x00)),
        2 => Some(rgb(0x00, 0xcd, 0x00)),
        3 => Some(rgb(0xcd, 0xcd, 0x00)),
        4 => Some(rgb(0x00, 0x00, 0xee)),
        5 => Some(rgb(0xcd, 0x00, 0xcd)),
        6 => Some(rgb(0x00, 0xcd, 0xcd)),
        7 => Some(rgb(0xe5, 0xe5, 0xe5)),
        8 => Some(rgb(0x7f, 0x7f, 0x7f)),
        9 => Some(rgb(0xff, 0x00, 0x00)),
        10 => Some(rgb(0x00, 0xff, 0x00)),
        11 => Some(rgb(0xff, 0xff, 0x00)),
        12 => Some(rgb(0x5c, 0x5c, 0xff)),
        13 => Some(rgb(0xff, 0x00, 0xff)),
        14 => Some(rgb(0x00, 0xff, 0xff)),
        15 => Some(rgb(0xff, 0xff, 0xff)),
        16..=231 => Some(xterm_color_cube(index)),
        232..=255 => Some(xterm_grayscale(index)),
        x if x == named_color_index(NamedColor::Foreground) => Some(rgb(0xff, 0xff, 0xff)),
        x if x == named_color_index(NamedColor::Background) => Some(rgb(0x00, 0x00, 0x00)),
        x if x == named_color_index(NamedColor::Cursor) => Some(rgb(0xff, 0xff, 0xff)),
        x if x == named_color_index(NamedColor::DimBlack) => Some(rgb(0x00, 0x00, 0x00)),
        x if x == named_color_index(NamedColor::DimRed) => Some(rgb(0x80, 0x00, 0x00)),
        x if x == named_color_index(NamedColor::DimGreen) => Some(rgb(0x00, 0x80, 0x00)),
        x if x == named_color_index(NamedColor::DimYellow) => Some(rgb(0x80, 0x80, 0x00)),
        x if x == named_color_index(NamedColor::DimBlue) => Some(rgb(0x00, 0x00, 0x80)),
        x if x == named_color_index(NamedColor::DimMagenta) => Some(rgb(0x80, 0x00, 0x80)),
        x if x == named_color_index(NamedColor::DimCyan) => Some(rgb(0x00, 0x80, 0x80)),
        x if x == named_color_index(NamedColor::DimWhite) => Some(rgb(0x80, 0x80, 0x80)),
        x if x == named_color_index(NamedColor::BrightForeground) => Some(rgb(0xff, 0xff, 0xff)),
        x if x == named_color_index(NamedColor::DimForeground) => Some(rgb(0x80, 0x80, 0x80)),
        _ => None,
    }
}

/// The variables a launch gives its program: what [`PtyClient::spawn_with_env_opts`]
/// passes, for a process dux runs in its place first.
pub(crate) fn launch_environment(
    cwd: &Path,
    env: &[(String, String)],
    identity: &crate::term_identity::TerminalIdentity,
    agent_environment: Option<&crate::agent_environment::AgentEnvironment>,
) -> Vec<(std::ffi::OsString, std::ffi::OsString)> {
    let inherited: Vec<std::ffi::OsString> = env::vars_os().map(|(name, _)| name).collect();
    environment_of(
        CommandBuilder::new(""),
        cwd,
        env,
        identity,
        agent_environment,
        &inherited,
    )
}

/// [`launch_environment`] on `base`, a builder that already holds the
/// environment the child would inherit, whose variable names are `inherited`.
fn environment_of(
    base: CommandBuilder,
    cwd: &Path,
    env: &[(String, String)],
    identity: &crate::term_identity::TerminalIdentity,
    agent_environment: Option<&crate::agent_environment::AgentEnvironment>,
    inherited: &[std::ffi::OsString],
) -> Vec<(std::ffi::OsString, std::ffi::OsString)> {
    let (cmd, _) = pty_command_from(base, &[], cwd, env, identity, agent_environment, inherited);
    let mut names: Vec<std::ffi::OsString> = inherited.to_vec();
    names.extend(env.iter().chain(&identity.set).map(|(name, _)| name.into()));
    names.extend(["PWD", "TERM", "COLORTERM"].map(std::ffi::OsString::from));
    names.sort();
    names.dedup();
    names
        .into_iter()
        .filter_map(|name| {
            let value = cmd.get_env(&name)?.to_os_string();
            Some((name, value))
        })
        .collect()
}

/// The command a PTY runs: `command` with `args` in `cwd`, the baseline terminal
/// variables, the resolved terminal identity, then the caller's `env`.
fn pty_command(
    command: &str,
    args: &[String],
    cwd: &Path,
    env: &[(String, String)],
    identity: &crate::term_identity::TerminalIdentity,
    agent_environment: Option<&crate::agent_environment::AgentEnvironment>,
) -> (CommandBuilder, Vec<String>) {
    let inherited: Vec<std::ffi::OsString> = env::vars_os().map(|(name, _)| name).collect();
    pty_command_from(
        CommandBuilder::new(command),
        args,
        cwd,
        env,
        identity,
        agent_environment,
        &inherited,
    )
}

/// [`pty_command`] on a builder holding the inherited environment, whose names are `inherited`.
/// With `agent_environment` only what it allows is kept; the second answer is the names held back.
fn pty_command_from(
    mut cmd: CommandBuilder,
    args: &[String],
    cwd: &Path,
    env: &[(String, String)],
    identity: &crate::term_identity::TerminalIdentity,
    agent_environment: Option<&crate::agent_environment::AgentEnvironment>,
    inherited: &[std::ffi::OsString],
) -> (CommandBuilder, Vec<String>) {
    for arg in args {
        cmd.arg(arg);
    }
    cmd.cwd(cwd);
    // The shell that would start the CLI names its folder in PWD; the one dux
    // inherited names the folder dux started in.
    cmd.env("PWD", cwd);
    let marks =
        crate::conversation::marks_to_remove(inherited.iter().filter_map(|name| name.to_str()));
    let mut held_back = Vec::new();
    if let Some(allowed) = agent_environment {
        let held = allowed.held_back(inherited.iter().map(std::ffi::OsString::as_os_str));
        for name in &held {
            cmd.env_remove(name);
        }
        held_back = crate::agent_environment::shown_names(&held);
        // What the person sets below, or dux's own removal of a mark, is not held back.
        held_back.retain(|name| !marks.contains(name) && !env.iter().any(|(set, _)| set == name));
    }
    for name in marks {
        cmd.env_remove(name);
    }
    apply_terminal_env(&mut cmd);
    // Apply the resolved identity between the baseline TERM/COLORTERM and the
    // caller's `[env]`, remove before set, so the user's own overrides always win.
    apply_identity_env(&mut cmd, identity);
    for (name, value) in env {
        cmd.env(name, value);
    }
    (cmd, held_back)
}

/// The read and write ends of a PTY's master. On failure `child`, already
/// forked, is killed and reaped, or it would run on with no `PtyClient` to
/// track or terminate it.
///
/// # Errors
///
/// Fails when either end cannot be had.
fn master_reader_and_writer(
    master: &dyn MasterPty,
    child: &mut (dyn Child + Send + Sync),
) -> Result<(
    Box<dyn std::io::Read + Send>,
    Box<dyn std::io::Write + Send>,
)> {
    let ends = master
        .try_clone_reader()
        .context("failed to clone PTY reader")
        .and_then(|reader| {
            let writer = master.take_writer().context("failed to take PTY writer")?;
            Ok((reader, writer))
        });
    if ends.is_err() {
        let _ = child.kill();
        let _ = child.wait();
    }
    ends
}

/// The palette index alacritty gives a named color, which is its discriminant.
#[expect(
    clippy::as_conversions,
    reason = "NamedColor's discriminants are its palette indices, and an enum has no From to read them"
)]
fn named_color_index(color: NamedColor) -> usize {
    color as usize
}

fn xterm_color_cube(index: usize) -> Rgb {
    const STEPS: [u8; 6] = [0x00, 0x5f, 0x87, 0xaf, 0xd7, 0xff];

    let idx = index - 16;
    let r = STEPS[idx / 36];
    let g = STEPS[(idx / 6) % 6];
    let b = STEPS[idx % 6];
    rgb(r, g, b)
}

fn xterm_grayscale(index: usize) -> Rgb {
    let level = 8 + u8::try_from(index - 232).expect("a grayscale index is 232..=255") * 10;
    rgb(level, level, level)
}

const fn rgb(r: u8, g: u8, b: u8) -> Rgb {
    Rgb { r, g, b }
}

#[cfg(test)]
mod tests {
    use super::*;
    use compact_str::CompactString;
    use portable_pty::CommandBuilder;

    /// A program that cannot start fails with its name as a name, so a surface
    /// draws it as a chip beside the system's reason.
    #[test]
    fn a_failed_spawn_names_the_program_as_a_name() {
        let program = "/dux-no-such-folder/sh";
        let Err(error) = PtyClient::spawn(program, &[], Path::new("/"), 24, 80, 10) else {
            panic!("a program that is not there cannot start");
        };
        assert_eq!(
            error.to_string(),
            format!("failed to spawn \"{program}\" in PTY")
        );
        assert_eq!(
            crate::answer::reason_of(&error).segments,
            Some(vec![
                crate::prose::ProseSegment::Text("failed to spawn ".to_string()),
                crate::prose::ProseSegment::Name {
                    name: program.to_string(),
                    quoted: true,
                },
                crate::prose::ProseSegment::Text(" in PTY".to_string()),
            ])
        );
    }

    /// A `PATH` whose `sleep` ignores SIGTERM and outlasts any test, so a watch
    /// that a TERM must stop, or a wait that a TERM must end, shows at once.
    fn path_with_a_sleep_that_ignores_term(dir: &Path) -> Vec<(String, String)> {
        let bin = dir.join("bin");
        std::fs::create_dir(&bin).expect("the bin folder");
        let sleep = bin.join("sleep");
        std::fs::write(&sleep, "#!/bin/sh\ntrap '' TERM\nexec /bin/sleep 60\n").expect("sleep");
        std::fs::set_permissions(&sleep, std::os::unix::fs::PermissionsExt::from_mode(0o755))
            .expect("sleep runs");
        let path = std::env::var("PATH").unwrap_or_default();
        vec![("PATH".to_string(), format!("{}:{path}", bin.display()))]
    }

    /// The processes in `client`'s session other than its own child.
    fn others_in_session(client: &PtyClient) -> Vec<String> {
        let session = client.process_session().expect("a session");
        let child = client.child_process_id().expect("a child");
        let table = crate::process_sessions::read_process_table();
        crate::process_sessions::members(&table, &[session], &[], std::process::id())
            .into_iter()
            .filter(|row| row.pid != child)
            .map(|row| format!("{} {}", row.pid, row.name))
            .collect()
    }

    /// A terminal whose child enters its folder itself is the same terminal: it
    /// opens there, its process is the program asked for, and its environment
    /// names the folder. A program that is not there is still refused at once.
    /// The watch over the folder is gone once the program runs, even when its
    /// sleep ignores SIGTERM.
    #[test]
    fn a_terminal_that_enters_its_folder_itself_opens_there() {
        let dir = tempfile::tempdir().expect("a folder");
        let folder = dir.path().join("it's here");
        std::fs::create_dir(&folder).expect("the folder");
        let env = path_with_a_sleep_that_ignores_term(dir.path());
        let opts = PtySpawnOptions {
            env: &env,
            track_agent_signals: false,
            conversation_reports_of: None,
            answers_status_question: true,
            identity: &crate::term_identity::TerminalIdentity::default(),
            agent_environment: None,
        };
        let script = r#"printf '%s\n' "$(pwd -P)" "$PWD" "${OLDPWD-none}" "$1" "$$" > said
exec /bin/sleep 30"#;
        let args: Vec<String> = ["-c", script, "name", "an arg"].map(str::to_string).into();
        let client =
            PtyClient::spawn_entering("bash", &args, &folder, (5, 40), 100, opts).expect("spawned");
        assert_eq!(client.spawn_dir(), folder);
        let deadline = Instant::now() + Duration::from_secs(10);
        let said = loop {
            match std::fs::read_to_string(folder.join("said")) {
                Ok(said) if said.lines().count() == 5 => break said,
                _ => assert!(Instant::now() < deadline, "the program never ran"),
            }
            thread::sleep(Duration::from_millis(20));
        };
        let real = folder.canonicalize().expect("real");
        assert_eq!(
            said.lines().collect::<Vec<_>>(),
            [
                real.to_str().expect("utf-8"),
                folder.to_str().expect("utf-8"),
                "none",
                "an arg",
                &client.child_process_id().expect("a child").to_string(),
            ]
        );
        assert_eq!(others_in_session(&client), Vec::<String>::new());
        assert!(!can_be_run("no-such-program-for-dux", &[]));
        assert!(can_be_run("sh", &[]));
        assert!(!can_be_run(
            "sh",
            &[("PATH".into(), folder.display().to_string())]
        ));
    }

    /// A terminal whose folder is gone by the time its child enters it starts
    /// nothing anywhere else, says why, and keeps no watch over the folder.
    #[test]
    fn a_terminal_whose_folder_is_gone_starts_nothing_and_says_why() {
        let dir = tempfile::tempdir().expect("a folder");
        let gone = dir.path().join("gone");
        let said = dir.path().join("said");
        let env = path_with_a_sleep_that_ignores_term(dir.path());
        let opts = PtySpawnOptions {
            env: &env,
            track_agent_signals: false,
            conversation_reports_of: None,
            answers_status_question: true,
            identity: &crate::term_identity::TerminalIdentity::default(),
            agent_environment: None,
        };
        let script = format!("pwd -P > '{}'", said.display());
        let args: Vec<String> = ["-c", &script].map(str::to_string).into();
        let client =
            PtyClient::spawn_entering("bash", &args, &gone, (10, 200), 100, opts).expect("spawned");
        let deadline = Instant::now() + Duration::from_secs(10);
        while !client.visible_text_excerpt(10).contains("could not enter") {
            assert!(Instant::now() < deadline, "the terminal never said why");
            thread::sleep(Duration::from_millis(20));
        }
        thread::sleep(Duration::from_millis(200));
        assert!(!said.exists(), "the program ran in another folder");
        assert!(
            client.is_live(),
            "the terminal closed before it could be read"
        );
        assert_eq!(others_in_session(&client), Vec::<String>::new());
        client.terminate();
    }

    /// The pgid guard behind `tcgetpgrp`: zero and negative raw values are
    /// invalid process-group ids and must map to `None`, never reach a
    /// `Pid`/`NonZero` construction. This is the exact hole that killed the
    /// engine thread in production: on macOS `tcgetpgrp` returns 0 for a PTY
    /// whose foreground process group is gone, and rustix 1.1.4 only guards
    /// that case on Linux before feeding the value to `from_raw_unchecked`
    /// (a debug-build assertion failure, an invalid `NonZeroI32` in release).
    #[test]
    fn valid_pgid_rejects_zero_and_negative_ids() {
        assert_eq!(valid_pgid(0), None);
        assert_eq!(valid_pgid(-1), None);
        assert_eq!(valid_pgid(i32::MIN), None);
        assert_eq!(valid_pgid(1), Some(1));
        assert_eq!(valid_pgid(43210), Some(43210));
    }

    /// The old `write_counts_as_typing` cases, folded into the classifier they
    /// were always a thin wrapper over: genuine input is Typing, and an empty
    /// frame, a focus report and every shape of mouse report are not.
    #[test]
    fn classify_pty_write_calls_only_genuine_input_typing() {
        for bytes in [
            &b"a"[..],
            b"hello",
            b"\r",     // Enter
            b"\x7f",   // Backspace
            b"\x1b[A", // Up arrow is real input
            b"\x1b[Z", // Shift-Tab is real input
        ] {
            assert_eq!(
                classify_pty_write(bytes),
                PtyWriteKind::Typing,
                "{bytes:?} is genuine input"
            );
        }

        assert_eq!(classify_pty_write(b""), PtyWriteKind::Ignored); // empty frame
        assert_eq!(classify_pty_write(b"\x1b[I"), PtyWriteKind::Ignored); // focus in
        assert_eq!(classify_pty_write(b"\x1b[O"), PtyWriteKind::Ignored); // focus out
        for bytes in [
            &b"\x1b[<0;10;5M"[..], // SGR press
            b"\x1b[<0;10;5m",      // SGR release
            b"\x1b[<64;10;5M",     // SGR wheel
            b"\x1b[<35;10;5M",     // SGR motion
            b"\x1b[M !!",          // legacy press
        ] {
            assert!(
                !matches!(classify_pty_write(bytes), PtyWriteKind::Typing),
                "{bytes:?} is a mouse report, never typing"
            );
        }
    }

    /// Every gesture the button field can encode, decoded rather than guessed
    /// at from the report's prefix. A wheel, a click and a move all start
    /// `ESC [ <` and mean three different things to the suppression windows.
    #[test]
    fn decode_mouse_report_tells_wheel_click_and_motion_apart() {
        // Wheel: buttons 4..7, i.e. bit 64 set with bit 128 clear.
        for cb in [64, 65, 66, 67] {
            let bytes = format!("\x1b[<{cb};10;5M").into_bytes();
            assert_eq!(
                decode_mouse_report(&bytes),
                Some(PointerReport::Wheel),
                "cb {cb} is a wheel notch"
            );
        }

        // Buttons: left/middle/right, pressed (M) and released (m).
        for cb in [0, 1, 2] {
            for terminator in ['M', 'm'] {
                let bytes = format!("\x1b[<{cb};10;5{terminator}").into_bytes();
                assert_eq!(
                    decode_mouse_report(&bytes),
                    Some(PointerReport::Button),
                    "cb {cb}{terminator} is a button press or release"
                );
            }
        }

        // A modifier held during a click does not change the gesture: shift (4),
        // meta (8) and ctrl (16) sit above the button bits.
        assert_eq!(
            decode_mouse_report(b"\x1b[<20;10;5M"),
            Some(PointerReport::Button),
            "ctrl+shift+left-click is still a click"
        );

        // High buttons (8..11) set bit 128 as well as bit 64 and are ordinary
        // buttons, not a wheel.
        assert_eq!(
            decode_mouse_report(b"\x1b[<128;10;5M"),
            Some(PointerReport::Button)
        );

        // Motion, with no button held (35 = 32 + "no button") and with the left
        // button held (32), i.e. a selection drag.
        assert_eq!(
            decode_mouse_report(b"\x1b[<35;10;5M"),
            Some(PointerReport::Motion),
            "a bare pointer move"
        );
        assert_eq!(
            decode_mouse_report(b"\x1b[<32;10;5M"),
            Some(PointerReport::Motion),
            "drag-motion is still motion"
        );
    }

    /// The legacy X10 form carries the same button bits, biased by 32.
    #[test]
    fn decode_mouse_report_reads_the_legacy_x10_form() {
        // 0x20 = button 0 pressed; coordinates are the two bytes after it.
        assert_eq!(
            decode_mouse_report(b"\x1b[M\x20\x21\x21"),
            Some(PointerReport::Button)
        );
        // 0x60 = 0x20 + 64: a wheel notch.
        assert_eq!(
            decode_mouse_report(b"\x1b[M\x60\x21\x21"),
            Some(PointerReport::Wheel)
        );
        // 0x40 = 0x20 + 32: motion.
        assert_eq!(
            decode_mouse_report(b"\x1b[M\x40\x21\x21"),
            Some(PointerReport::Motion)
        );
    }

    /// Nothing here may panic, and a report dux cannot read must classify as
    /// Ignored: not typing (it is plainly a mouse report) and no suppression
    /// (we do not know what gesture it was).
    #[test]
    fn a_malformed_mouse_report_is_ignored_and_never_panics() {
        for bytes in [
            &b"\x1b[<"[..],           // introducer only
            b"\x1b[<64",              // no coordinates
            b"\x1b[<64;10",           // one coordinate
            b"\x1b[<64;10;5",         // no terminator
            b"\x1b[<64;10;5X",        // wrong terminator
            b"\x1b[<;10;5M",          // empty button field
            b"\x1b[<9999999999;1;1M", // absurdly long number
            b"\x1b[<64;10;5;7M",      // too many fields
            b"\x1b[M",                // legacy introducer only
            b"\x1b[M\x20",            // legacy, truncated
            b"\x1b[M\x20\x21",        // legacy, still truncated
            b"\x1b[M\x01\x21\x21",    // legacy, byte below the 32 bias
        ] {
            assert_eq!(
                classify_pty_write(bytes),
                PtyWriteKind::Ignored,
                "{bytes:?} is unreadable and must stamp nothing"
            );
            assert_eq!(decode_mouse_report(bytes), None);
        }
    }

    fn viewport_lines(snapshot: &TerminalSnapshot) -> Vec<String> {
        let mut rows = vec![String::new(); usize::from(snapshot.rows)];
        for cell in &snapshot.cells {
            if let Some(line) = rows.get_mut(usize::from(cell.row)) {
                while line.len() < usize::from(cell.col) {
                    line.push(' ');
                }
                line.push_str(&cell.symbol);
            }
        }
        rows
    }

    /// Wait until the PTY viewport shows `needle` (proving the reader thread has
    /// consumed the child's output), or panic after a bounded wait.
    fn wait_for_viewport(client: &PtyClient, needle: &str) {
        for _ in 0..50 {
            let snapshot = client.snapshot();
            if viewport_lines(&snapshot)
                .iter()
                .any(|line| line.contains(needle))
            {
                return;
            }
            std::thread::sleep(std::time::Duration::from_millis(10));
        }
        panic!("timed out waiting for {needle:?} in the PTY viewport");
    }

    /// A child that repaints its bottom-right corner on demand: every line it
    /// reads makes it home the cursor to an over-large position, which the
    /// emulator clamps to whatever geometry it currently has. Driven by input
    /// rather than by a `SIGWINCH` trap on purpose: POSIX shells defer a trap
    /// until the foreground command returns, so a signal-driven repaint is not a
    /// deterministic thing for a test to wait on, while a line the test writes is.
    const CORNER_REPAINTER: &str =
        "stty -echo; while IFS= read -r n; do printf '\\033[999;999H@'; done";

    #[test]
    fn resize_parses_no_pty_bytes_between_the_ioctl_and_the_emulator_resize() {
        // The invariant: the `TIOCSWINSZ` and the emulator resize are one critical
        // section, so a repaint provoked by the resize cannot be parsed into the
        // old geometry. The gate holds the section open right after the ioctl and
        // the helper thread makes the child paint into that window; the reader has
        // to be observably QUEUED on the terminal lock, and once released its
        // bytes must land in the NEW geometry. With the ioctl outside the lock the
        // reader takes the lock first and the '@' is clamped to the old width.
        let args = vec!["-c".to_string(), CORNER_REPAINTER.to_string()];
        let client =
            PtyClient::spawn("/bin/sh", &args, Path::new("."), 24, 80, 100).expect("spawn pty");

        // Prove the child is up and the old clamp is what it looks like, so a
        // silent spawn failure cannot pass this test by painting nothing.
        client.write_bytes(b"go\n").expect("write to pty");
        wait_for_viewport(&client, "@");
        assert_eq!(
            corner_row_width(&client),
            80,
            "at 24x80 the clamped repaint must sit at the last column of 80"
        );

        let gate = Arc::new(ResizeTestGate {
            terminal: Arc::as_ptr(&client.terminal).addr(),
            waiting: AtomicUsize::new(0),
            entered: AtomicBool::new(false),
            release: Mutex::new(false),
            released: std::sync::Condvar::new(),
        });
        *RESIZE_TEST_GATE.lock().expect("gate slot poisoned") = Some(Arc::clone(&gate));

        // The client is not `Sync`, so the resize runs on this thread and the
        // helper drives the child through a clone of the write queue's sender.
        let writer_tx = client.writer.sender();
        let helper = {
            let gate = Arc::clone(&gate);
            std::thread::spawn(move || {
                let deadline = std::time::Duration::from_secs(10);
                let start = Instant::now();
                while !gate.entered.load(Ordering::Acquire) && start.elapsed() < deadline {
                    std::thread::sleep(std::time::Duration::from_millis(1));
                }
                let entered = gate.entered.load(Ordering::Acquire);
                pty_queue_send(&writer_tx, b"go\n".to_vec());
                let start = Instant::now();
                while gate.waiting.load(Ordering::Acquire) == 0 && start.elapsed() < deadline {
                    std::thread::sleep(std::time::Duration::from_millis(1));
                }
                let queued = gate.waiting.load(Ordering::Acquire);
                *gate.release.lock().expect("resize gate mutex poisoned") = true;
                gate.released.notify_all();
                (entered, queued)
            })
        };

        client.resize(24, 120).expect("resize");
        let (entered, queued) = helper.join().expect("helper thread panicked");
        *RESIZE_TEST_GATE.lock().expect("gate slot poisoned") = None;

        assert!(entered, "the resize never reached its critical section");
        assert!(
            queued > 0,
            "the reader never queued on the terminal lock, so this run proves \
             nothing about the ordering"
        );

        // The repaint that was pending throughout the critical section must be
        // clamped to the NEW width.
        for _ in 0..200 {
            if corner_row_width(&client) == 120 {
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(10));
        }
        assert_eq!(
            corner_row_width(&client),
            120,
            "the repaint was parsed into the pre-resize geometry, so PTY bytes \
             reached the emulator between the ioctl and the emulator resize"
        );
    }

    /// Width of the one viewport row carrying the corner marker, counting the
    /// padding the clamp left in front of it. Char-based, never byte-based.
    fn corner_row_width(client: &PtyClient) -> usize {
        let snapshot = client.snapshot();
        viewport_lines(&snapshot)
            .iter()
            .filter(|line| line.contains('@'))
            .map(|line| line.trim_end().chars().count())
            .max()
            .unwrap_or(0)
    }

    // A one-shot child that emits, in order: an OSC 9;4 working progress report, an
    // OSC 9 notification, a bare bell, then a visible "X" sync marker.
    const SIGNAL_EMITTER: &str = "printf '\\033]9;4;1;50\\007\\033]9;hi\\007\\007X'";

    #[test]
    fn agent_signals_are_scanned_on_the_tracked_path() {
        // The raw-byte scanner (not the emulator) is the single detection path for
        // the bell, OSC notifications, and progress. On the agent (tracked) spawn
        // path all three land: a bare bell/notification arms `take_attention` and
        // a progress report populates `progress_report`.
        let args = vec!["-c".to_string(), SIGNAL_EMITTER.to_string()];
        let client = PtyClient::spawn_with_env_opts(
            "/bin/sh",
            &args,
            Path::new("."),
            5,
            40,
            100,
            PtySpawnOptions {
                env: &[],
                track_agent_signals: true,
                conversation_reports_of: None,
                answers_status_question: true,
                identity: &crate::term_identity::TerminalIdentity::default(),
                agent_environment: None,
            },
        )
        .expect("spawn pty");
        wait_for_viewport(&client, "X");

        let report = client.progress_report().expect("a progress report");
        assert!(report.working, "9;4;1 is a working progress state");
        assert!(
            client.take_attention(crate::pty::BellPolicy::Counts),
            "the notification and bell must arm attention"
        );
    }

    /// A report the reader takes in only after the child is reaped is not placed
    /// by the child's pid, which may name another process by then.
    #[test]
    fn a_report_taken_in_after_the_reap_is_not_placed_by_the_child() {
        let script = "sleep 0.3; printf '\\033]7577;pid=%s\\007' $$; exit 0";
        let args = vec!["-c".to_string(), script.to_string()];
        let mut client = PtyClient::spawn_with_env_opts(
            "/bin/sh",
            &args,
            Path::new("."),
            5,
            40,
            100,
            PtySpawnOptions {
                env: &[],
                track_agent_signals: true,
                conversation_reports_of: Some(crate::known_cli::copilot::CLI),
                answers_status_question: true,
                identity: &crate::term_identity::TerminalIdentity::default(),
                agent_environment: None,
            },
        )
        .expect("spawn pty");
        let child = client.child_process_id().expect("a pid");
        let queue = Arc::clone(&client.conversation_reports);
        let held = queue.lock().expect("the queue");
        let deadline = Instant::now() + Duration::from_secs(10);
        while client.try_wait().is_none() {
            assert!(Instant::now() < deadline, "the child never exited");
            thread::sleep(Duration::from_millis(20));
        }
        drop(held);
        while !client.is_exited() {
            assert!(Instant::now() < deadline, "the reader never ended");
            thread::sleep(Duration::from_millis(20));
        }
        let senders: Vec<_> = client
            .take_conversation_reports()
            .into_iter()
            .map(|report| report.sender)
            .collect();
        assert_eq!(senders, [Some((child, None))]);
    }

    /// A thread that panicked while it held the report queue leaves it whole, so
    /// the reports after it still reach the engine.
    #[test]
    fn a_report_after_a_panic_with_the_queue_held_is_still_taken() {
        let script = "sleep 0.3; printf '\\033]7577;pid=%s\\007' $$; sleep 5";
        let args = vec!["-c".to_string(), script.to_string()];
        let client = PtyClient::spawn_with_env_opts(
            "/bin/sh",
            &args,
            Path::new("."),
            5,
            40,
            100,
            PtySpawnOptions {
                env: &[],
                track_agent_signals: true,
                conversation_reports_of: Some(crate::known_cli::copilot::CLI),
                answers_status_question: true,
                identity: &crate::term_identity::TerminalIdentity::default(),
                agent_environment: None,
            },
        )
        .expect("spawn pty");
        let queue = Arc::clone(&client.conversation_reports);
        let _ = thread::spawn(move || {
            let _held = queue.lock().expect("the queue");
            panic!("a panic while the queue is held");
        })
        .join();
        let deadline = Instant::now() + Duration::from_secs(10);
        let mut taken = Vec::new();
        while taken.is_empty() {
            assert!(
                Instant::now() < deadline,
                "the report never reached the engine"
            );
            thread::sleep(Duration::from_millis(20));
            taken = client.take_conversation_reports();
        }
        client.terminate();
    }

    #[test]
    fn agent_captures_passthrough_sequences() {
        // A clipboard SET plus a notification, then a sync marker.
        let emit = "printf '\\033]52;c;aGk=\\007\\033]9;hi\\007X'";
        let args = vec!["-c".to_string(), emit.to_string()];
        let client = PtyClient::spawn_with_env_opts(
            "/bin/sh",
            &args,
            Path::new("."),
            5,
            40,
            100,
            PtySpawnOptions {
                env: &[],
                track_agent_signals: true,
                conversation_reports_of: None,
                answers_status_question: true,
                identity: &crate::term_identity::TerminalIdentity::default(),
                agent_environment: None,
            },
        )
        .expect("spawn pty");
        wait_for_viewport(&client, "X");

        let caps = client.take_passthrough();
        let kinds: Vec<_> = caps.iter().map(|c| c.kind).collect();
        assert!(kinds.contains(&crate::attention::CapturedKind::ClipboardSet));
        assert!(kinds.contains(&crate::attention::CapturedKind::Notify));
        assert_eq!(
            client.take_passthrough(),
            Vec::<crate::attention::CapturedSeq>::new()
        );
    }

    #[test]
    fn companion_captures_no_passthrough() {
        // With signal tracking off (a companion shell), nothing is captured.
        let emit = "printf '\\033]9;hi\\007\\033]52;c;aGk=\\007X'";
        let args = vec!["-c".to_string(), emit.to_string()];
        let client = PtyClient::spawn_with_env_opts(
            "/bin/sh",
            &args,
            Path::new("."),
            5,
            40,
            100,
            PtySpawnOptions {
                env: &[],
                track_agent_signals: false,
                conversation_reports_of: None,
                answers_status_question: true,
                identity: &crate::term_identity::TerminalIdentity::default(),
                agent_environment: None,
            },
        )
        .expect("spawn pty");
        wait_for_viewport(&client, "X");
        assert_eq!(
            client.take_passthrough(),
            Vec::<crate::attention::CapturedSeq>::new()
        );
    }

    #[test]
    fn passthrough_ring_is_capped_drop_oldest() {
        // Emit far more NUMBERED sequences than the ring holds, then a trailing X.
        // The ring must cap at PASSTHROUGH_RING_CAP and keep exactly the LAST
        // cap-worth (the oldest dropped), not merely stay under the cap.
        const TOTAL: usize = 200;
        let emit = format!(
            "for i in $(seq 1 {TOTAL}); do printf '\\033]9;n%d\\007' \"$i\"; done; printf X"
        );
        let args = vec!["-c".to_string(), emit];
        let client = PtyClient::spawn_with_env_opts(
            "/bin/sh",
            &args,
            Path::new("."),
            5,
            40,
            100,
            PtySpawnOptions {
                env: &[],
                track_agent_signals: true,
                conversation_reports_of: None,
                answers_status_question: true,
                identity: &crate::term_identity::TerminalIdentity::default(),
                agent_environment: None,
            },
        )
        .expect("spawn pty");
        // X is printed AFTER every sequence, so its visibility proves the reader
        // thread processed all TOTAL captures (the ring push precedes the terminal
        // write within each scan pass).
        wait_for_viewport(&client, "X");
        let drained = client.take_passthrough();
        assert_eq!(
            drained.len(),
            PASSTHROUGH_RING_CAP,
            "the ring must retain exactly its cap once flooded"
        );
        assert!(!drained.is_empty(), "the ring must not be vacuously empty");
        // The retained sequences are the LAST cap-worth: n(TOTAL-cap+1)..=n(TOTAL).
        let first_kept = TOTAL - PASSTHROUGH_RING_CAP + 1;
        assert_eq!(
            drained.first().map(|s| s.bytes.clone()),
            Some(format!("\x1b]9;n{first_kept}\x1b\\").into_bytes()),
            "oldest retained sequence must be n{first_kept} (older ones dropped)"
        );
        assert_eq!(
            drained.last().map(|s| s.bytes.clone()),
            Some(format!("\x1b]9;n{TOTAL}\x1b\\").into_bytes()),
            "newest retained sequence must be n{TOTAL}"
        );
    }

    #[test]
    fn bell_alone_is_gated_by_count_bell() {
        // A bare bell (no notification) must only arm attention when the caller
        // opts to count bells, mirroring the `attention_on_bell` preference.
        let args = vec!["-c".to_string(), "printf '\\007X'".to_string()];
        let client = PtyClient::spawn_with_env_opts(
            "/bin/sh",
            &args,
            Path::new("."),
            5,
            40,
            100,
            PtySpawnOptions {
                env: &[],
                track_agent_signals: true,
                conversation_reports_of: None,
                answers_status_question: true,
                identity: &crate::term_identity::TerminalIdentity::default(),
                agent_environment: None,
            },
        )
        .expect("spawn pty");
        wait_for_viewport(&client, "X");

        assert!(
            !client.take_attention(crate::pty::BellPolicy::Ignored),
            "a bell must be ignored when bells are not counted"
        );
    }

    #[test]
    fn companion_terminals_never_scan_agent_signals() {
        // Companion terminals spawn with tracking OFF: the very same bytes must
        // leave `take_attention` and `progress_report` inert, so a plain shell can
        // never raise a spurious attention flag or working override.
        let args = vec!["-c".to_string(), SIGNAL_EMITTER.to_string()];
        let client = PtyClient::spawn_with_env_opts(
            "/bin/sh",
            &args,
            Path::new("."),
            5,
            40,
            100,
            PtySpawnOptions {
                env: &[],
                track_agent_signals: false,
                conversation_reports_of: None,
                answers_status_question: true,
                identity: &crate::term_identity::TerminalIdentity::default(),
                agent_environment: None,
            },
        )
        .expect("spawn pty");
        wait_for_viewport(&client, "X");

        assert!(
            client.progress_report().is_none(),
            "an untracked companion must record no progress"
        );
        assert!(
            !client.take_attention(crate::pty::BellPolicy::Counts),
            "an untracked companion must never arm attention"
        );
    }

    #[test]
    fn take_content_change_fires_on_text_not_on_osc_or_cursor() {
        let mut terminal = TerminalState::with_scrollback(4, 20, 100);

        terminal.process(b"hello");
        assert!(
            terminal.take_content_change(),
            "printing text must register a visible change"
        );

        terminal.process(b"\x1b]9;4;1;50\x1b\\");
        assert!(
            !terminal.take_content_change(),
            "an OSC 9;4 progress report changes no visible content"
        );

        terminal.process(b"\x1b[2;3H");
        assert!(
            !terminal.take_content_change(),
            "a cursor move writes no visible content"
        );

        terminal.process(b" world");
        assert!(
            terminal.take_content_change(),
            "printing more text must register a visible change"
        );
    }

    /// The answer table for a child's device queries. dux-core is the ONE
    /// emulator that answers them (the browser's xterm.js is a viewer and is
    /// silenced by `suppressViewerReports`), so each query must produce exactly
    /// one reply, and each reply must be something dux actually knows.
    ///
    /// The reply travels back through the PTY master as if typed, which is what
    /// every real terminal does with a query it finds in a program's output: a
    /// `cat` of a file containing `OSC 11 ; ? ST` leaves the answer sitting in
    /// the tty input queue for the shell to read at its next prompt. That is not
    /// a bug to be fixed here; the table below is what keeps the ANSWERS honest.
    #[test]
    fn device_queries_get_exactly_one_reply_each() {
        let table: &[(&[u8], &[u8])] = &[
            // Colors. The emulator is headless: the palette it reports is the
            // xterm default until the CHILD repaints a slot, because a single
            // PTY can be watched from the TUI and a browser at once and their
            // backgrounds need not agree. So the answer is "a dark terminal",
            // not a measurement of either surface.
            (b"\x1b]10;?\x1b\\", b"\x1b]10;rgb:ffff/ffff/ffff\x1b\\"),
            (b"\x1b]11;?\x1b\\", b"\x1b]11;rgb:0000/0000/0000\x1b\\"),
            (b"\x1b]11;?\x07", b"\x1b]11;rgb:0000/0000/0000\x07"),
            (b"\x1b]4;1;?\x1b\\", b"\x1b]4;1;rgb:cdcd/0000/0000\x1b\\"),
            // Device attributes and status.
            (b"\x1b[c", b"\x1b[?6c"),
            (b"\x1b[5n", b"\x1b[0n"),
            (b"\x1b[6n", b"\x1b[1;1R"),
            (b"\x1b[?2004$p", b"\x1b[?2004;2$y"),
            // Geometry IN CHARACTERS is a fact the emulator holds.
            (b"\x1b[18t", b"\x1b[8;24;80t"),
        ];
        for (query, reply) in table {
            let mut terminal = TerminalState::with_scrollback(24, 80, 100);
            assert_eq!(
                terminal.process(query),
                reply.to_vec(),
                "query {:?} must be answered exactly once, with {:?}",
                String::from_utf8_lossy(query),
                String::from_utf8_lossy(reply),
            );
        }
    }

    #[test]
    fn the_emulator_never_answers_or_keeps_a_childs_kitty_keyboard_requests() {
        let mut terminal = TerminalState::with_scrollback(24, 80, 100);
        assert!(
            terminal.process(b"\x1b[?u").is_empty(),
            "a Kitty keyboard query gets no answer"
        );
        terminal.process(b"\x1b[>1u");
        terminal.process(b"\x1b[=1;1u");
        assert!(
            !terminal
                .term
                .mode()
                .intersects(TermMode::KITTY_KEYBOARD_PROTOCOL),
            "a push and a set leave no Kitty bit in the mode"
        );
        // A full reset empties the title stack the emulator's eviction removes
        // from, then more pushes than its stack may hold arrive in one write.
        terminal.process(b"\x1bc");
        terminal.process(&b"\x1b[>1u".repeat(5_000));
        assert!(
            !terminal
                .term
                .mode()
                .intersects(TermMode::KITTY_KEYBOARD_PROTOCOL)
        );
    }

    /// Replies leave in the order their queries arrived, whatever kind of
    /// reply each one is. A color query is answered through a different event
    /// than a cursor report, so they must not be collected separately: a chunk
    /// holding both would come back with every cursor-style reply first.
    #[test]
    fn a_color_reply_precedes_a_cursor_report_queried_after_it() {
        let mut terminal = TerminalState::with_scrollback(24, 80, 100);
        assert_eq!(
            String::from_utf8_lossy(&terminal.process(b"\x1b]11;?\x1b\\\x1b[6n")),
            "\x1b]11;rgb:0000/0000/0000\x1b\\\x1b[1;1R",
        );
    }

    #[test]
    fn stacked_queries_are_answered_in_arrival_order() {
        let cases: &[(&[u8], &str)] = &[
            (
                b"\x1b]10;?\x1b\\\x1b]11;?\x1b\\\x1b[c",
                "\x1b]10;rgb:ffff/ffff/ffff\x1b\\\x1b]11;rgb:0000/0000/0000\x1b\\\x1b[?6c",
            ),
            (
                b"\x1b[c\x1b]10;?\x1b\\\x1b]11;?\x1b\\",
                "\x1b[?6c\x1b]10;rgb:ffff/ffff/ffff\x1b\\\x1b]11;rgb:0000/0000/0000\x1b\\",
            ),
            (
                b"\x1b[5n\x1b]11;?\x07\x1b[6n\x1b]10;?\x07\x1b[5n",
                "\x1b[0n\x1b]11;rgb:0000/0000/0000\x07\x1b[1;1R\x1b]10;rgb:ffff/ffff/ffff\x07\x1b[0n",
            ),
            (
                b"\x1b]4;1;?\x1b\\\x1b[5n\x1b]12;?\x1b\\\x1b[6n",
                "\x1b]4;1;rgb:cdcd/0000/0000\x1b\\\x1b[0n\x1b]12;rgb:ffff/ffff/ffff\x1b\\\x1b[1;1R",
            ),
        ];
        for (queries, replies) in cases {
            let mut terminal = TerminalState::with_scrollback(24, 80, 100);
            assert_eq!(
                String::from_utf8_lossy(&terminal.process(queries)),
                *replies,
                "queries {:?} must be answered in the order they arrived",
                String::from_utf8_lossy(queries),
            );
        }
    }

    /// The order holds when the queries straddle chunk boundaries too: each
    /// chunk's replies leave before the next chunk is parsed, and a query split
    /// mid-sequence is answered in the chunk that completes it.
    #[test]
    fn queries_split_across_chunks_are_answered_in_arrival_order() {
        let mut terminal = TerminalState::with_scrollback(24, 80, 100);
        let mut replies = Vec::new();
        for chunk in [
            &b"\x1b]11"[..],
            b";?\x1b",
            b"\\\x1b[",
            b"6n\x1b]10;?",
            b"\x07",
        ] {
            replies.extend(terminal.process(chunk));
        }
        assert_eq!(
            String::from_utf8_lossy(&replies),
            "\x1b]11;rgb:0000/0000/0000\x1b\\\x1b[1;1R\x1b]10;rgb:ffff/ffff/ffff\x07",
        );
    }

    /// `gh auth login` failed with `could not prompt: unexpected escape
    /// sequence from terminal: ['\x1b' ']']`. gh detects the background
    /// through termenv, which writes `OSC 11 ; ? ST` and then `CSI 6n` as a
    /// fence, and reads ONE response: an OSC reply means the terminal supports
    /// the query, anything else means it does not, and termenv stops reading.
    /// A cursor report arriving first therefore left the OSC 11 reply in the
    /// tty for the next reader, survey's own cursor query, to choke on. This
    /// replays that read: the first reply must be the OSC one, the second the
    /// cursor report, and nothing may follow.
    #[test]
    fn termenv_background_probe_reads_the_osc_reply_before_its_fence() {
        // termenv's readNextResponse: an OSC reply ends at ST or BEL, a CSI
        // reply at its final byte `R`.
        fn next_response(input: &[u8]) -> Option<(&[u8], bool, &[u8])> {
            if input.len() < 2 || input[0] != 0x1b {
                return None;
            }
            let is_osc = input[1] == b']';
            let end = if is_osc {
                (2..input.len()).find_map(|i| match input[i] {
                    0x07 => Some(i + 1),
                    b'\\' if input[i - 1] == 0x1b => Some(i + 1),
                    _ => None,
                })?
            } else {
                input.iter().position(|&b| b == b'R')? + 1
            };
            Some((&input[..end], is_osc, &input[end..]))
        }

        let mut terminal = TerminalState::with_scrollback(24, 80, 100);
        let replies = terminal.process(b"\x1b]11;?\x1b\\\x1b[6n");

        let (first, first_is_osc, rest) =
            next_response(&replies).expect("termenv must read a first response");
        assert!(
            first_is_osc,
            "termenv takes a non-OSC first response to mean no OSC 11 support and stops \
             reading, stranding the OSC reply; got {:?} first",
            String::from_utf8_lossy(first),
        );
        assert_eq!(first, b"\x1b]11;rgb:0000/0000/0000\x1b\\");
        let (fence, fence_is_osc, rest) =
            next_response(rest).expect("termenv reads the cursor report fence next");
        assert!(!fence_is_osc);
        assert_eq!(fence, b"\x1b[1;1R");
        assert!(
            rest.is_empty(),
            "nothing may be left in the tty for the next reader, got {:?}",
            String::from_utf8_lossy(rest),
        );
    }

    /// Geometry IN PIXELS is a fact a headless emulator does not hold: there is
    /// no window, no font and no cell box here, and the two surfaces that render
    /// this PTY measure different ones. Answering `CSI 4 ; 0 ; 0 t` is not a
    /// polite "unknown", it is a measurement of zero, and a caller that divides
    /// the reported height by the row count to size an image gets zero or a
    /// division by it. Silence is the honest answer and the one dux already
    /// gives to the neighbouring cell-size query (`CSI 16 t`), which the
    /// emulator has never had a handler for.
    #[test]
    fn pixel_geometry_queries_are_left_unanswered() {
        let mut terminal = TerminalState::with_scrollback(24, 80, 100);
        assert!(
            terminal.process(b"\x1b[14t").is_empty(),
            "the text-area size in pixels must not be answered with a fabricated zero"
        );
        assert!(
            terminal.process(b"\x1b[16t").is_empty(),
            "the cell size in pixels must stay unanswered too"
        );
    }

    #[test]
    fn scrollback_reaches_beyond_visible_rows() {
        let mut terminal = TerminalState::with_scrollback(3, 12, 100);
        terminal.process(b"one\r\ntwo\r\nthree\r\nfour\r\nfive\r\n");

        assert_eq!(terminal.term.grid().history_size(), 3);

        terminal.set_scrollback(terminal.term.grid().history_size());
        let top = terminal.snapshot();
        let lines = viewport_lines(&top);

        assert_eq!(top.scrollback_total, 3);
        assert!(lines.iter().any(|line| line.contains("one")));
        assert!(lines.iter().any(|line| line.contains("two")));
    }

    /// "Did the provider say anything a human could read" is asked of the whole
    /// grid, viewport and scrollback alike, and answered by the characters
    /// rather than by how many rows they took.
    #[test]
    fn readable_output_is_decided_by_characters_not_rows() {
        let terminal = TerminalState::with_scrollback(6, 20, 100);
        assert!(
            !terminal.has_readable_output(),
            "a blank grid holds nothing to read"
        );

        let mut terminal = TerminalState::with_scrollback(6, 20, 100);
        terminal.process(b"\x1b[?1049h\x1b[2J\x1b[H   \t\r\n  \r\n\x1b[?25l");
        assert!(
            !terminal.has_readable_output(),
            "escape sequences and blanks are not readable text"
        );

        let mut terminal = TerminalState::with_scrollback(6, 20, 100);
        terminal.process(b"no\r\n");
        assert!(
            terminal.has_readable_output(),
            "a single visible word means the provider spoke"
        );

        let mut terminal = TerminalState::with_scrollback(2, 20, 100);
        terminal.process(b"gone\r\n");
        for _ in 0..8 {
            terminal.process(b"\r\n");
        }
        assert!(
            terminal.term.grid().history_size() > 0,
            "the fixture must actually push the word into history"
        );
        assert!(
            terminal.has_readable_output(),
            "a word in the scrollback still counts"
        );

        let mut terminal = TerminalState::with_scrollback(6, 20, 100);
        terminal.process("日本語".as_bytes());
        assert!(
            terminal.has_readable_output(),
            "a wide character is readable text"
        );
        let mut terminal = TerminalState::with_scrollback(6, 20, 100);
        terminal.process("¿qué?".as_bytes());
        assert!(
            terminal.has_readable_output(),
            "a non-ASCII character is readable text"
        );
    }

    #[test]
    fn scrolling_while_output_arrives_keeps_valid_offset() {
        let mut terminal = TerminalState::with_scrollback(3, 16, 100);
        terminal.process(b"one\r\ntwo\r\nthree\r\nfour\r\nfive\r\n");
        terminal.set_scrollback(terminal.term.grid().history_size());

        terminal.process(b"six\r\nseven\r\n");
        let snapshot = terminal.snapshot();

        assert!(snapshot.scrollback_offset <= terminal.term.grid().history_size());
        assert_eq!(
            snapshot.scrollback_total,
            terminal.term.grid().history_size()
        );
        assert!(terminal.term.grid().history_size() >= 5);
    }

    #[test]
    fn visible_change_fires_while_scrolled_past_the_viewport() {
        // The question `take_content_change` answers is "did the child produce
        // visible output", which is a property of the terminal and not of where
        // the human is looking. This is exactly the state the live path is in
        // whenever the operator reads history while the child keeps talking,
        // which the reader no longer stops parsing for; driving `TerminalState`
        // directly just pins the property without spawning a PTY.
        let mut terminal = TerminalState::with_scrollback(3, 16, 100);
        terminal.process(b"one\r\ntwo\r\nthree\r\nfour\r\nfive\r\nsix\r\nseven\r\n");

        // Scroll back FURTHER than one screen height, so the displayed viewport
        // is entirely immutable history.
        let history = terminal.term.grid().history_size();
        assert!(
            history > terminal.term.screen_lines(),
            "precondition: more history than one screen ({history} vs {})",
            terminal.term.screen_lines()
        );
        terminal.set_scrollback(history);
        // Prime the fingerprint so the assertion below is about the new output.
        terminal.take_content_change();

        terminal.process(b"eight\r\n");

        assert!(
            terminal.take_content_change(),
            "output printed while the user reads history is still the agent working"
        );
    }

    #[test]
    fn region_scroll_while_scrolled_back_keeps_offset_renderable() {
        // Panic guard for alacritty_terminal 0.26.0: its `Grid::scroll_up` bumps
        // the display offset for every scroll while the offset is non-zero, but
        // only pushes to history when the region starts at row zero, and it
        // clamps to `max_scroll_limit` rather than to the current history size.
        // A top-margin region scrolled while the user is scrolled back and the
        // history ring is unsaturated therefore drives the offset past the
        // history size, and the next render panics in `grid/storage.rs`.
        let mut terminal = TerminalState::with_scrollback(5, 16, 1000);
        terminal.process(b"one\r\ntwo\r\nthree\r\nfour\r\nfive\r\nsix\r\nseven\r\n");
        let history = terminal.term.grid().history_size();
        assert!(history > 0, "precondition: some history exists");
        assert!(
            history < 1000,
            "precondition: the history ring is unsaturated ({history})"
        );
        terminal.set_scrollback(history);

        // A scrolling region with a TOP margin (rows 2..5), then scroll it.
        terminal.process(b"\x1b[2;5r");
        terminal.process(b"\x1b[5;1H");
        for _ in 0..8 {
            terminal.process(b"\n");
        }

        let history = terminal.term.grid().history_size();
        let offset = terminal.term.grid().display_offset();
        assert!(
            offset <= history,
            "display offset {offset} must stay within history size {history}"
        );
        // The panic lives in the render path, not in the number, so prove the
        // render completes too.
        let snapshot = terminal.snapshot();
        assert!(snapshot.scrollback_offset <= snapshot.scrollback_total);
    }

    #[test]
    fn row_emit_width_trims_only_unwrapped_rows() {
        let mut cells = vec![Cell::default(); 6];
        cells[0].c = 'h';
        cells[1].c = 'i';
        assert_eq!(row_emit_width(&cells, 6, RowEnd::Ends), 2, "right-trimmed");
        assert_eq!(
            row_emit_width(&cells, 6, RowEnd::SoftWrapped),
            6,
            "a wrapped row is whole"
        );

        let mut colored = vec![Cell::default(); 3];
        colored[2].bg = TermColor::Named(NamedColor::Red);
        assert_eq!(
            row_emit_width(&colored, 3, RowEnd::Ends),
            3,
            "a colored trailing space is visible, so it survives the trim"
        );

        assert_eq!(
            row_emit_width(&vec![Cell::default(); 4], 4, RowEnd::Ends),
            0
        );
    }

    #[test]
    fn push_replay_cell_emits_one_style_run_and_skips_wide_spacers() {
        let palette = alacritty_terminal::term::color::Colors::default();
        let mut out = String::new();
        let mut last_style = None;
        let mut cell = Cell {
            c: 'a',
            ..Cell::default()
        };
        push_replay_cell(&mut out, &cell, &palette, &mut last_style);
        let after_first = out.len();
        assert!(out.ends_with('a'), "the glyph is written: {out:?}");
        assert!(last_style.is_some(), "the style run is now open");

        cell.c = 'b';
        push_replay_cell(&mut out, &cell, &palette, &mut last_style);
        assert_eq!(
            out.len(),
            after_first + 1,
            "an unchanged style repeats no SGR: {out:?}"
        );

        let spacer = Cell {
            c: 'x',
            flags: Flags::WIDE_CHAR_SPACER,
            ..Cell::default()
        };
        let before_spacer = out.clone();
        push_replay_cell(&mut out, &spacer, &palette, &mut last_style);
        assert_eq!(out, before_spacer, "a wide-char spacer writes nothing");

        let tab = Cell {
            c: '\t',
            ..Cell::default()
        };
        out.clear();
        push_replay_cell(&mut out, &tab, &palette, &mut last_style);
        assert_eq!(out, " ", "a control character is written as a space");
    }

    #[test]
    fn reconnect_repaint_includes_scrollback_history() {
        let mut terminal = TerminalState::with_scrollback(4, 20, 1000);
        for i in 0..12 {
            terminal.process(format!("line{i}\r\n").as_bytes());
        }
        assert!(
            terminal.term.grid().history_size() > 0,
            "precondition: terminal has scrollback history"
        );

        let replay = String::from_utf8(terminal.reconnect_repaint()).unwrap();
        assert!(
            replay.contains("line0"),
            "earliest history line must be replayed, got:\n{replay}"
        );
        assert!(replay.contains("line11"), "recent line must be present");

        // The viewport-only repaint (the previous behavior) omits scrolled-off
        // history: this is exactly the gap this method closes.
        let viewport_only = String::from_utf8(synthesize_repaint(
            &terminal.snapshot(),
            ScreenBuffer::Primary,
            ScrollRegion::full(4),
        ))
        .unwrap();
        assert!(
            !viewport_only.contains("line0"),
            "sanity: viewport-only repaint omits scrolled-off history"
        );
    }

    /// Read the scrolling region a live terminal is ACTUALLY using, without an
    /// accessor for it.
    ///
    /// Origin mode is the lever: while it is on, the engine resolves a row
    /// coordinate against the region instead of the screen, clamping it into
    /// `start ..= end - 1`. So homing the cursor lands it on the region's first
    /// row, and asking for a row far past the bottom lands it on the region's
    /// last. Reading the cursor back after each gives both margins exactly, with
    /// no scrolling and without disturbing a single cell. Origin mode is turned
    /// back off afterwards so the probe leaves no state behind.
    ///
    /// This is deliberately a behavioural reading rather than a second copy of the
    /// tracker's arithmetic: if it were the same arithmetic it could agree with
    /// the tracker while both disagreed with the terminal, which is the failure
    /// the test exists to catch.
    ///
    /// It resolves every region a program can actually end up with, but not an
    /// EMPTY one. The engine clamps a top margin to the screen height rather than
    /// to the last row, so a region asked for entirely below the screen collapses
    /// to `start == end`; the same clamp then pins any probe row to `end - 1`, so
    /// an empty region reads back exactly like the one-row region above it. That
    /// is a property of the engine and not of this probe, and it is covered
    /// separately by `an_empty_region_is_reported_and_written_as_the_whole_screen`.
    fn probe_live_scroll_region(terminal: &mut TerminalState) -> (i32, i32) {
        let cursor_line = |terminal: &TerminalState| terminal.term.grid().cursor.point.line.0;

        // `?6h` homes the cursor as it engages, which under origin mode is the top
        // margin.
        terminal.process(b"\x1b[?6h");
        let start = cursor_line(terminal);
        // Far past any plausible screen height, so it clamps to the bottom margin.
        terminal.process(b"\x1b[9999;1H");
        let last = cursor_line(terminal);
        terminal.process(b"\x1b[?6l");

        (start, last + 1)
    }

    /// Drive one byte sequence through a real terminal and through the tracker,
    /// and assert they end up with the same scrolling region.
    fn assert_region_agrees(label: &str, rows: u16, steps: &[&[u8]]) {
        let mut terminal = TerminalState::with_scrollback(rows, 20, 100);
        for step in steps {
            terminal.process(step);
        }

        let tracked = terminal.scroll_region.region();
        let (live_start, live_end) = probe_live_scroll_region(&mut terminal);

        assert_eq!(
            (tracked.start, tracked.end),
            (live_start, live_end),
            "{label}: the tracked scrolling region must match the one the terminal is really using"
        );
        assert_eq!(
            tracked.screen_lines,
            i32::from(rows),
            "{label}: the tracked region must be measured against the current screen height"
        );
    }

    #[test]
    fn tracked_scroll_region_agrees_with_the_terminal() {
        // Nothing written at all: both sides start at the whole screen.
        assert_region_agrees("construction", 24, &[]);
        // Ordinary output moves nothing.
        assert_region_agrees("plain output", 24, &[b"hello\r\nworld\r\n"]);
        // A program pinning a header and a footer.
        assert_region_agrees("explicit set", 24, &[b"\x1b[3;20r"]);
        // The bottom margin omitted means the last row.
        assert_region_agrees("open bottom margin", 24, &[b"\x1b[5r"]);
        // A region set, then narrowed again.
        assert_region_agrees("set twice", 24, &[b"\x1b[3;20r", b"\x1b[8;12r"]);
        // A bottom margin past the last row is clamped to the screen height.
        assert_region_agrees("bottom margin past the screen", 24, &[b"\x1b[3;40r"]);
        // An inverted pair is refused outright and leaves the region alone.
        assert_region_agrees(
            "inverted pair ignored",
            24,
            &[b"\x1b[10;12r", b"\x1b[20;5r"],
        );
        // The whole screen written out explicitly.
        assert_region_agrees("explicit whole screen", 24, &[b"\x1b[1;24r"]);
        // A full reset (RIS) widens the region back to the whole screen. An
        // observer watching only the explicit set reports the stale margins here.
        assert_region_agrees("full reset after a set", 24, &[b"\x1b[3;20r", b"\x1bc"]);
        // Split across chunk boundaries, mid-escape, which is the shape real PTY
        // reads arrive in.
        assert_region_agrees("split across reads", 24, &[b"\x1b[3", b";2", b"0r"]);
        // Bracketed by a synchronized update, so the bytes travel through both
        // parsers' sync buffering.
        assert_region_agrees(
            "inside a synchronized update",
            24,
            &[b"\x1b[?2026h\x1b[4;18rtext\x1b[?2026l"],
        );
        // Column mode (DECCOLM). The engine widens the region back to the whole
        // screen as one of the sequence's side effects, and it does so by calling
        // its own handler method directly rather than through the parser, so no
        // callback carries it. Both polarities run the same side effects.
        assert_region_agrees(
            "column mode set after a set",
            24,
            &[b"\x1b[3;20r", b"\x1b[?3h"],
        );
        assert_region_agrees(
            "column mode unset after a set",
            24,
            &[b"\x1b[3;20r", b"\x1b[?3l"],
        );
    }

    #[test]
    fn an_empty_region_is_reported_and_written_as_the_whole_screen() {
        // Both margins below the last row. The engine clamps each to the screen
        // height (not to the last row), so the region collapses to `24..24` and
        // scrolls nothing at all. The tracker reproduces that exactly, and the
        // repaint writes it as the whole-screen reset, because there is no DECSTBM
        // spelling for an empty region and the inverted pair that would describe
        // it is one a client throws away.
        let mut terminal = TerminalState::with_scrollback(24, 20, 100);
        terminal.process(b"\x1b[30;40r");

        let tracked = terminal.scroll_region.region();
        assert_eq!((tracked.start, tracked.end), (24, 24));
        assert!(!tracked.is_full_screen());
        assert_eq!(tracked.decstbm_sequence(), "\x1b[r");
    }

    #[test]
    fn tracked_scroll_region_agrees_with_the_terminal_across_a_resize() {
        // A resize widens the engine's region back to the whole screen at the new
        // height, and nothing in the byte stream says so. An observer that watches
        // only the bytes reports the pre-resize margins forever after.
        let mut terminal = TerminalState::with_scrollback(24, 20, 100);
        terminal.process(b"\x1b[3;20r");
        terminal.resize(10, 20);

        let tracked = terminal.scroll_region.region();
        let (live_start, live_end) = probe_live_scroll_region(&mut terminal);

        assert_eq!(
            (tracked.start, tracked.end),
            (live_start, live_end),
            "a resize must move the tracked region exactly as it moves the terminal's"
        );
        assert!(
            tracked.is_full_screen(),
            "a resize widens the region back to the whole screen, got {tracked:?}"
        );

        // And a region set after the resize is measured against the new height.
        terminal.process(b"\x1b[2;9r");
        let tracked = terminal.scroll_region.region();
        let (live_start, live_end) = probe_live_scroll_region(&mut terminal);
        assert_eq!((tracked.start, tracked.end), (live_start, live_end));
    }

    #[test]
    fn a_resize_to_the_size_already_in_effect_leaves_the_region_alone() {
        // The engine returns from a resize before touching its region when both
        // dimensions already match, so a same-size resize moves nothing there and
        // must move nothing here either. This is not a corner case: a browser
        // client sends its size on every reconnect, every tab focus, every
        // visibility change and every input claim, and almost all of those are
        // the size already in effect. A tracker that widened on each of them
        // would report the whole screen while the child still had its margins,
        // and the next reconnect would then clobber a region the program still
        // has, which is worse than not restoring one at all.
        let mut terminal = TerminalState::with_scrollback(24, 20, 100);
        terminal.process(b"\x1b[3;20r");
        terminal.resize(24, 20);

        let tracked = terminal.scroll_region.region();
        let (live_start, live_end) = probe_live_scroll_region(&mut terminal);
        assert_eq!(
            (tracked.start, tracked.end),
            (live_start, live_end),
            "a same-size resize must leave the tracked region where the terminal still has it"
        );
        assert_eq!(
            (tracked.start, tracked.end),
            (2, 20),
            "the region the program set must survive a same-size resize, got {tracked:?}"
        );

        // A change in COLUMNS alone still resets the engine's region, so a
        // rows-only comparison is not enough to decide this.
        terminal.resize(24, 40);
        let tracked = terminal.scroll_region.region();
        let (live_start, live_end) = probe_live_scroll_region(&mut terminal);
        assert_eq!(
            (tracked.start, tracked.end),
            (live_start, live_end),
            "a columns-only resize must widen the tracked region exactly as it widens the terminal's"
        );
        assert!(
            tracked.is_full_screen(),
            "a columns-only resize widens the region back to the whole screen, got {tracked:?}"
        );
    }

    /// What the engine does to its scrolling region at one of its region-moving
    /// sites.
    #[derive(Debug, Clone, Copy, PartialEq, Eq)]
    enum RegionMove {
        /// Widens back to every row of the current screen.
        WidensToWholeScreen,
        /// Narrows to this half-open row range.
        NarrowsTo(i32, i32),
        /// Leaves the region exactly where it already was.
        LeavesItAlone,
    }

    /// Every place the terminal engine moves its scrolling region, with the
    /// trigger that reaches it and what it does when it gets there.
    ///
    /// This list, not the byte sequences in
    /// `tracked_scroll_region_agrees_with_the_terminal`, is what gives the mirror
    /// its coverage. Those cases all drive sequences the observer already
    /// implements a callback for, so they can only ever confirm that a door the
    /// observer is watching is still watched. The failure this design is actually
    /// exposed to is the opposite one: the engine moving its region through a
    /// door the observer is NOT watching, which is exactly how the column-mode
    /// site was missed. Enumerating the sites is what opens those doors.
    ///
    /// The sites were read out of the dependency by finding every assignment to
    /// the engine's private region field and every caller that reaches one:
    /// construction, resize, full reset (RIS), the explicit DECSTBM set, and
    /// column mode (DECCOLM), which reaches the explicit set by an internal call
    /// that bypasses the parser. Be honest about what this test can do: it cannot
    /// discover a SIXTH site on its own, because a site nobody has named has no
    /// trigger to drive. What it does is make the set explicit and checkable, so
    /// a dependency bump is a matter of re-reading the field's assignments
    /// against this list rather than guessing.
    fn engine_region_moving_sites() -> Vec<(&'static str, &'static [u8], RegionMove)> {
        vec![
            // The explicit DECSTBM set, the one site a program drives on purpose.
            (
                "explicit set (DECSTBM)",
                b"\x1b[8;12r",
                RegionMove::NarrowsTo(7, 12),
            ),
            // A full reset. Widens, and says nothing else about it.
            (
                "full reset (RIS)",
                b"\x1bc",
                RegionMove::WidensToWholeScreen,
            ),
            // Column mode, both polarities. Widens as a side effect, through an
            // internal call the parser never sees.
            (
                "column mode set (DECCOLM)",
                b"\x1b[?3h",
                RegionMove::WidensToWholeScreen,
            ),
            (
                "column mode unset (DECCOLM)",
                b"\x1b[?3l",
                RegionMove::WidensToWholeScreen,
            ),
            // A sequence that moves no region at all, so a case that passed by
            // doing nothing would be caught by the assertion that the engine
            // really moved.
            ("ordinary output", b"hello\r\n", RegionMove::LeavesItAlone),
        ]
    }

    #[test]
    fn the_tracker_follows_the_engine_at_every_site_that_moves_the_region() {
        // Construction, the one site with no trigger to drive: a terminal that has
        // been written to not at all starts at the whole screen on both sides.
        let mut terminal = TerminalState::with_scrollback(24, 20, 100);
        let tracked = terminal.scroll_region.region();
        assert_eq!(tracked, ScrollRegion::full(24));
        assert_eq!(
            (tracked.start, tracked.end),
            probe_live_scroll_region(&mut terminal),
            "construction: the tracker and the terminal must start on the same region"
        );

        // Resize, the other site with no byte sequence behind it, in both of its
        // outcomes. Covered in full by its own two tests, named here so this list
        // is not read as the complete set.
        //
        // - `tracked_scroll_region_agrees_with_the_terminal_across_a_resize`
        // - `a_resize_to_the_size_already_in_effect_leaves_the_region_alone`

        for (label, trigger, expected) in engine_region_moving_sites() {
            let mut terminal = TerminalState::with_scrollback(24, 20, 100);
            // Narrow first, so a site that widens has something to widen from and
            // a site that changes nothing has something to preserve.
            terminal.process(b"\x1b[3;20r");
            assert_eq!(
                probe_live_scroll_region(&mut terminal),
                (2, 20),
                "{label}: sanity, the setup must actually narrow the terminal's region"
            );

            terminal.process(trigger);

            let live = probe_live_scroll_region(&mut terminal);
            let expected_live = match expected {
                RegionMove::WidensToWholeScreen => (0, 24),
                RegionMove::NarrowsTo(start, end) => (start, end),
                RegionMove::LeavesItAlone => (2, 20),
            };
            // Assert what the ENGINE did first. If a dependency bump changes a
            // site's behaviour, this is what says so, rather than the two sides
            // quietly agreeing on something new.
            assert_eq!(
                live, expected_live,
                "{label}: the terminal did not move its region the way this site says it does"
            );

            let tracked = terminal.scroll_region.region();
            assert_eq!(
                (tracked.start, tracked.end),
                live,
                "{label}: the tracker must follow the engine through this site"
            );
        }
    }

    #[test]
    fn reconnect_repaint_restores_the_scroll_region_on_the_alt_screen() {
        let mut terminal = TerminalState::with_scrollback(6, 20, 100);
        terminal.process(b"\x1b[?1049h");
        terminal.process(b"\x1b[2;5r");
        terminal.process(b"\x1b[1;1Hheader");
        // A cursor position no painting step would emit on its own, so the
        // ordering assertions below cannot latch onto the wrong sequence.
        terminal.process(b"\x1b[4;3H");

        let replay = String::from_utf8(terminal.reconnect_repaint()).unwrap();
        let region_at = replay.find("\x1b[2;5r").unwrap_or_else(|| {
            panic!("the replay must re-assert the scroll region, got:\n{replay:?}")
        });
        let cells_at = replay
            .find("header")
            .expect("the replay must paint the cells");
        let cursor_at = replay
            .find("\x1b[4;3H")
            .expect("the replay must place the cursor");

        assert!(
            cells_at < region_at,
            "the cells are painted with absolute addressing, so the region must come after them: {replay:?}"
        );
        assert!(
            region_at < cursor_at,
            "setting the region homes the cursor, so the cursor must come after it: {replay:?}"
        );
        assert!(
            replay[..cells_at].contains("\x1b[r"),
            "the replay must widen to the whole screen before painting: {replay:?}"
        );
    }

    #[test]
    fn reconnect_repaint_restores_the_scroll_region_on_the_main_screen() {
        let mut terminal = TerminalState::with_scrollback(6, 20, 100);
        terminal.process(b"one\r\ntwo\r\n");
        terminal.process(b"\x1b[2;5r");
        terminal.process(b"\x1b[4;3H");

        let replay = String::from_utf8(terminal.reconnect_repaint()).unwrap();
        let region_at = replay.find("\x1b[2;5r").unwrap_or_else(|| {
            panic!("the replay must re-assert the scroll region, got:\n{replay:?}")
        });
        let text_at = replay
            .find("two")
            .expect("the replay must print the history");
        let cursor_at = replay
            .find("\x1b[4;3H")
            .expect("the replay must place the cursor");

        assert!(
            text_at < region_at,
            "the history is printed and allowed to scroll, so the region must come after it: {replay:?}"
        );
        assert!(
            region_at < cursor_at,
            "setting the region homes the cursor, so the cursor must come after it: {replay:?}"
        );
        assert!(
            replay[..text_at].contains("\x1b[r"),
            "the replay must widen to the whole screen before printing: {replay:?}"
        );
    }

    #[test]
    fn reconnect_repaint_widens_to_the_whole_screen_when_the_child_has_no_region() {
        let mut terminal = TerminalState::with_scrollback(6, 20, 100);
        terminal.process(b"\x1b[?1049h");
        terminal.process(b"plain");

        let replay = String::from_utf8(terminal.reconnect_repaint()).unwrap();
        // Exactly two: the widening before the painting and the restore after it,
        // both of which are the whole screen because that is what the child has.
        // A client arriving from another PTY with a narrow region gets widened
        // rather than left with someone else's margins.
        assert_eq!(
            replay.matches("\x1b[r").count(),
            2,
            "the whole screen must be asserted before and after the painting: {replay:?}"
        );
    }

    #[test]
    fn reconnect_repaint_clears_origin_mode_before_it_positions_anything() {
        // The repaint sets a scrolling region and then places the cursor
        // absolutely. Under origin mode that final row would be read relative to
        // the region's top margin, so a client that arrives with the flag already
        // on (one switching over from another PTY that had it) would put the
        // cursor a whole margin too low. Clearing the flag up front makes the
        // frame's own coordinates mean what they say. It is not a restore: the
        // child's own origin mode is still not carried across, which the
        // `mode_restore_sequence` docs spell out.
        for alt_screen in [false, true] {
            let mut terminal = TerminalState::with_scrollback(6, 20, 100);
            if alt_screen {
                terminal.process(b"\x1b[?1049h");
            }
            terminal.process(b"one\r\ntwo\r\n");
            terminal.process(b"\x1b[2;5r");
            terminal.process(b"\x1b[4;3H");

            let replay = String::from_utf8(terminal.reconnect_repaint()).unwrap();
            let origin_off_at = replay.find("\x1b[?6l").unwrap_or_else(|| {
                panic!(
                    "the replay must clear origin mode, got (alt_screen={alt_screen}):\n{replay:?}"
                )
            });
            let region_at = replay
                .find("\x1b[2;5r")
                .expect("the replay must re-assert the scroll region");
            let cursor_at = replay
                .find("\x1b[4;3H")
                .expect("the replay must place the cursor");
            assert!(
                origin_off_at < region_at && origin_off_at < cursor_at,
                "origin mode must be cleared before any region or cursor is set (alt_screen={alt_screen}): {replay:?}"
            );
            assert!(
                !replay.contains("\x1b[?6h"),
                "the replay must never turn origin mode ON (alt_screen={alt_screen}): {replay:?}"
            );
        }
    }

    #[test]
    fn reconnect_repaint_resets_background_before_hard_newline() {
        // A line painted with a non-default background, followed by a plain
        // line. The replay must emit a reset BEFORE the `\r\n` so a scroll on
        // the client fills the next row with the default background instead of
        // bleeding the colored background downward (Background-Color-Erase).
        // See the comment in `reconnect_repaint`.
        let mut terminal = TerminalState::with_scrollback(4, 20, 100);
        terminal.process(b"\x1b[41mRED\x1b[0m\r\nplain\r\n");
        let replay = String::from_utf8(terminal.reconnect_repaint()).unwrap();
        assert!(
            replay.contains("\x1b[0m\r\n"),
            "a reset must precede the newline after a colored line, got:\n{replay:?}"
        );
    }

    #[test]
    fn snapshot_interns_osc8_hyperlinks() {
        let mut terminal = TerminalState::with_scrollback(3, 40, 100);
        // An OSC 8 hyperlink wrapping the letter "X", then a plain "Y".
        terminal.process(b"\x1b]8;;https://example.com\x1b\\X\x1b]8;;\x1b\\Y");
        let snapshot = terminal.snapshot();

        assert_eq!(snapshot.links, vec!["https://example.com".to_string()]);
        let x = snapshot
            .cells
            .iter()
            .find(|c| c.symbol == "X")
            .expect("cell X");
        assert_eq!(x.link, Some(0));
        let y = snapshot
            .cells
            .iter()
            .find(|c| c.symbol == "Y")
            .expect("cell Y");
        assert_eq!(y.link, None);

        assert_eq!(TerminalSnapshot::empty().links, Vec::<String>::new());
    }

    #[test]
    fn snapshot_skips_links_when_collect_links_false() {
        let mut terminal = TerminalState::with_scrollback(3, 40, 100);
        terminal.process(b"\x1b]8;;https://example.com\x1b\\X\x1b]8;;\x1b\\Y");
        let mut snap = TerminalSnapshot::empty();
        terminal.snapshot_into(&mut snap, crate::pty::Hyperlinks::Skip);
        assert!(
            snap.links.is_empty(),
            "no interning when collect_links=false"
        );
        assert!(
            snap.cells.iter().all(|c| c.link.is_none()),
            "no cell carries a link when collect_links=false"
        );
    }

    #[test]
    fn snapshot_ignores_non_http_link_schemes() {
        let mut terminal = TerminalState::with_scrollback(3, 40, 100);
        terminal.process(b"\x1b]8;;file:///etc/passwd\x1b\\X\x1b]8;;\x1b\\Y");
        let snapshot = terminal.snapshot();
        assert!(
            snapshot.links.is_empty(),
            "file:// must not be interned as a forwardable link"
        );
        let x = snapshot
            .cells
            .iter()
            .find(|c| c.symbol == "X")
            .expect("cell X");
        assert_eq!(x.link, None);
    }

    #[test]
    fn reconnect_repaint_alt_screen_matches_viewport_repaint() {
        let mut terminal = TerminalState::with_scrollback(5, 20, 100);
        terminal.process(b"main screen line\r\n");
        terminal.process(b"\x1b[?1049h"); // enter the alternate screen
        terminal.process(b"alt content");
        assert!(terminal.is_alt_screen());

        // On the alt screen there is no scrollback to replay, so the reconnect
        // repaint is the viewport-only repaint plus the private-mode restore and
        // the cursor/palette baseline a reconnecting client needs
        // (`synthesize_repaint` takes a snapshot, which carries cells and no
        // modes, so it cannot emit those blocks itself).
        let mut expected = synthesize_repaint(
            &terminal.snapshot(),
            ScreenBuffer::Alternate,
            terminal.scroll_region.region(),
        );
        expected.extend_from_slice(mode_restore_sequence(*terminal.term.mode()).as_bytes());
        expected.extend_from_slice(
            cursor_and_palette_restore_sequence(
                terminal.term.cursor_style(),
                terminal.term.colors(),
            )
            .as_bytes(),
        );
        assert_eq!(terminal.reconnect_repaint(), expected);
    }

    // The two ANSI (non-private) modes the engine tracks. Insert mode is the one
    // that visibly corrupts a reconnect: a program sitting in it comes back with
    // the client OVERWRITING at the cursor where the program expects each
    // character to push the rest of the line right.
    #[test]
    fn reconnect_repaint_restores_the_ansi_modes() {
        for alt in [false, true] {
            let mut src = TerminalState::with_scrollback(6, 20, 100);
            if alt {
                src.process(b"\x1b[?1049h");
            }
            // IRM (`CSI 4 h`) and LNM (`CSI 20 h`). Neither is a private mode:
            // the private `?4` is DECSCLM smooth scrolling, which the engine does
            // not track at all.
            src.process(b"\x1b[4h\x1b[20h");
            src.process(b"content");
            assert!(src.term.mode().contains(TermMode::INSERT));
            assert!(src.term.mode().contains(TermMode::LINE_FEED_NEW_LINE));

            let mut dst = TerminalState::with_scrollback(6, 20, 100);
            dst.process(&src.reconnect_repaint());

            assert!(
                dst.term.mode().contains(TermMode::INSERT),
                "replay must re-assert insert mode (alt screen: {alt})",
            );
            assert!(
                dst.term.mode().contains(TermMode::LINE_FEED_NEW_LINE),
                "replay must re-assert line-feed/new-line mode (alt screen: {alt})",
            );
        }
    }

    #[test]
    fn reconnect_repaint_clears_stale_ansi_modes() {
        let mut src = TerminalState::with_scrollback(6, 20, 100);
        src.process(b"plain output\r\n");

        // A client left over from a different app carries both; the child has
        // neither, so a full assignment has to put them back off.
        let mut dst = TerminalState::with_scrollback(6, 20, 100);
        dst.process(b"\x1b[4h\x1b[20h");
        dst.process(&src.reconnect_repaint());

        assert!(
            !dst.term.mode().contains(TermMode::INSERT),
            "replay must clear stale insert mode",
        );
        assert!(
            !dst.term.mode().contains(TermMode::LINE_FEED_NEW_LINE),
            "replay must clear stale line-feed/new-line mode",
        );
    }

    // A hidden cursor still HAS a position, and the replay sets a scrolling
    // region, which homes the cursor. Emitting no positioning for a hidden cursor
    // therefore leaves the client's cursor at the origin instead of where the
    // program's is: harmless while the program addresses absolutely, wrong the
    // moment it moves relatively or prints.
    #[test]
    fn reconnect_repaint_places_a_hidden_cursor_where_the_program_left_it() {
        for alt in [false, true] {
            let mut src = TerminalState::with_scrollback(6, 20, 100);
            if alt {
                src.process(b"\x1b[?1049h");
            }
            src.process(b"\x1b[2;5Habc\x1b[?25l");
            let want = {
                let renderable = src.term.renderable_content();
                term::point_to_viewport(renderable.display_offset, renderable.cursor.point)
            };
            assert!(want.is_some());

            let mut dst = TerminalState::with_scrollback(6, 20, 100);
            dst.process(&src.reconnect_repaint());

            let got = {
                let renderable = dst.term.renderable_content();
                term::point_to_viewport(renderable.display_offset, renderable.cursor.point)
            };
            assert_eq!(
                got, want,
                "a hidden cursor must come back where the program left it, not \
                 homed by the scrolling-region restore (alt screen: {alt})",
            );
            assert!(
                !dst.term.mode().contains(TermMode::SHOW_CURSOR),
                "and it must still be hidden (alt screen: {alt})",
            );
        }
    }

    // A reconnecting web client resets its terminal before applying the replay,
    // so every private MODE the child enabled at its own startup is gone by the
    // time the replay lands. Modes are terminal state, not cell content, so a
    // repaint that only redraws cells leaves the client silently mismatched:
    // with mouse tracking lost, the web pane's touch-scroll forward path (which
    // is gated on `mouseTrackingMode !== "none"`) has nothing to forward to and
    // a finger drag over a full-screen agent does nothing at all.
    #[test]
    fn reconnect_repaint_restores_private_modes_on_the_alt_screen() {
        let mut src = TerminalState::with_scrollback(6, 20, 100);
        // A full-screen agent's startup: alt screen, button+drag mouse tracking
        // in SGR encoding, bracketed paste, application cursor keys, and a
        // hidden cursor.
        src.process(b"\x1b[?1049h\x1b[?1002h\x1b[?1006h\x1b[?2004h\x1b[?1h\x1b[?25l");
        src.process(b"alt content");
        assert!(src.is_alt_screen());
        assert!(src.has_mouse_mode());

        // The client resets, then applies the replay: a FRESH terminal is
        // exactly the state the replay has to rebuild from.
        let mut dst = TerminalState::with_scrollback(6, 20, 100);
        dst.process(&src.reconnect_repaint());

        assert!(dst.is_alt_screen(), "replay must restore the alt screen");
        assert!(
            dst.has_mouse_mode(),
            "replay must re-assert the child's mouse tracking mode",
        );
        assert!(
            dst.term.mode().contains(TermMode::MOUSE_DRAG),
            "replay must re-assert button-event (1002) tracking specifically",
        );
        assert!(
            dst.term.mode().contains(TermMode::SGR_MOUSE),
            "replay must re-assert SGR (1006) mouse encoding",
        );
        assert!(
            dst.term.mode().contains(TermMode::BRACKETED_PASTE),
            "replay must re-assert bracketed paste",
        );
        assert!(
            dst.term.mode().contains(TermMode::APP_CURSOR),
            "replay must re-assert application cursor keys",
        );
        assert!(
            !dst.term.mode().contains(TermMode::SHOW_CURSOR),
            "replay must re-assert a hidden cursor",
        );
    }

    // Same contract on the main screen, where the replay is a line stream rather
    // than a positioned repaint. A shell that turned autowrap OFF or enabled
    // bracketed paste must come back that way too.
    #[test]
    fn reconnect_repaint_restores_private_modes_on_the_main_screen() {
        let mut src = TerminalState::with_scrollback(6, 20, 100);
        src.process(b"\x1b[?2004h\x1b[?1000h\x1b[?1006h\x1b[?7l");
        src.process(b"prompt$ ");
        assert!(!src.is_alt_screen());

        let mut dst = TerminalState::with_scrollback(6, 20, 100);
        dst.process(&src.reconnect_repaint());

        assert!(
            dst.term.mode().contains(TermMode::BRACKETED_PASTE),
            "replay must re-assert bracketed paste on the main screen",
        );
        assert!(
            dst.term.mode().contains(TermMode::MOUSE_REPORT_CLICK),
            "replay must re-assert click (1000) tracking on the main screen",
        );
        assert!(
            dst.term.mode().contains(TermMode::SGR_MOUSE),
            "replay must re-assert SGR mouse encoding on the main screen",
        );
        assert!(
            !dst.term.mode().contains(TermMode::LINE_WRAP),
            "replay must restore autowrap-off after using autowrap to rebuild \
             soft-wrapped rows",
        );
    }

    // Modes are restored from the emulator's tracked flags, never guessed, and a
    // child that set nothing must get the default terminal back rather than a
    // block of stale mode sets.
    #[test]
    fn reconnect_repaint_restores_default_modes_when_the_child_set_none() {
        let mut src = TerminalState::with_scrollback(6, 20, 100);
        src.process(b"plain output\r\n");

        // A client left over from a DIFFERENT app (mouse tracking and bracketed
        // paste on) must be put back to the defaults this child actually has.
        let mut dst = TerminalState::with_scrollback(6, 20, 100);
        dst.process(b"\x1b[?1002h\x1b[?1006h\x1b[?2004h\x1b[?25l");
        dst.process(&src.reconnect_repaint());

        assert!(
            !dst.has_mouse_mode(),
            "replay must clear stale mouse tracking"
        );
        assert!(
            !dst.term.mode().contains(TermMode::SGR_MOUSE),
            "replay must clear stale SGR mouse encoding",
        );
        assert!(
            !dst.term.mode().contains(TermMode::BRACKETED_PASTE),
            "replay must clear stale bracketed paste",
        );
        assert!(
            dst.term.mode().contains(TermMode::SHOW_CURSOR),
            "replay must restore a visible cursor",
        );
        assert!(
            dst.term.mode().contains(TermMode::LINE_WRAP),
            "replay must restore autowrap-on",
        );
    }

    #[test]
    fn mode_restore_sequence_emits_both_polarities() {
        let all_off = mode_restore_sequence(TermMode::empty());
        assert!(all_off.contains("\x1b[?1000l"), "{all_off:?}");
        assert!(all_off.contains("\x1b[?1006l"), "{all_off:?}");
        assert!(all_off.contains("\x1b[?2004l"), "{all_off:?}");
        assert!(all_off.contains("\x1b[?25l"), "{all_off:?}");
        assert!(all_off.contains("\x1b[?7l"), "{all_off:?}");
        assert!(all_off.contains("\x1b>"), "{all_off:?}");

        let on = mode_restore_sequence(
            TermMode::MOUSE_MOTION
                | TermMode::SGR_MOUSE
                | TermMode::BRACKETED_PASTE
                | TermMode::SHOW_CURSOR
                | TermMode::LINE_WRAP
                | TermMode::APP_KEYPAD
                | TermMode::FOCUS_IN_OUT
                | TermMode::ALTERNATE_SCROLL,
        );
        assert!(on.contains("\x1b[?1003h"), "{on:?}");
        assert!(on.contains("\x1b[?1006h"), "{on:?}");
        assert!(on.contains("\x1b[?2004h"), "{on:?}");
        assert!(on.contains("\x1b[?25h"), "{on:?}");
        assert!(on.contains("\x1b[?7h"), "{on:?}");
        assert!(on.contains("\x1b[?1004h"), "{on:?}");
        assert!(on.contains("\x1b[?1007h"), "{on:?}");
        assert!(on.contains("\x1b="), "{on:?}");

        // Cursor addressing modes are deliberately NOT restored: the repaint
        // paints with absolute positions and never re-asserts a scroll region,
        // so re-enabling origin mode would misplace every later write.
        assert!(!on.contains("\x1b[?6"), "{on:?}");
        assert!(!all_off.contains("\x1b[?6"), "{all_off:?}");
    }

    /// The `OSC 104/110/111/112` prefix the palette half always leads with: a
    /// client-side reset does not scrub colour overrides, so every restore
    /// starts from the client's own defaults before re-asserting diffs.
    const PALETTE_RESETS: &str = "\x1b]104\x1b\\\x1b]110\x1b\\\x1b]111\x1b\\\x1b]112\x1b\\";

    #[test]
    fn cursor_and_palette_restore_of_untouched_state_asserts_only_the_baseline() {
        // An untouched terminal still emits the baseline: the full palette
        // resets (a client reset cannot scrub OSC overrides itself), plus the
        // current cursor style, which is always asserted because alacritty
        // cannot report "never set" and the client's own default is unknowable.
        let seq = cursor_and_palette_restore_sequence(
            alacritty_terminal::vte::ansi::CursorStyle::default(),
            &term::color::Colors::default(),
        );
        assert_eq!(seq, format!("\x1b[2 q{PALETTE_RESETS}"), "{seq:?}");
    }

    #[test]
    fn cursor_and_palette_restore_round_trips_a_set_cursor_style() {
        use alacritty_terminal::vte::ansi::{CursorShape, CursorStyle};

        for (shape, blinking, expected) in [
            (CursorShape::Block, true, "\x1b[1 q"),
            // Steady block is not suppressed as "the client default": dux's web
            // client opens xterm with a blinking cursor, so a child that asked
            // for DECSCUSR 2 must get it.
            (CursorShape::Block, false, "\x1b[2 q"),
            (CursorShape::Underline, true, "\x1b[3 q"),
            (CursorShape::Underline, false, "\x1b[4 q"),
            (CursorShape::Beam, true, "\x1b[5 q"),
            (CursorShape::Beam, false, "\x1b[6 q"),
        ] {
            let seq = cursor_and_palette_restore_sequence(
                CursorStyle { shape, blinking },
                &term::color::Colors::default(),
            );
            assert_eq!(
                seq,
                format!("{expected}{PALETTE_RESETS}"),
                "{shape:?} blinking={blinking}"
            );
        }

        // A hidden cursor has no DECSCUSR spelling; `?25` in the mode block is the
        // one that carries it, so only the palette baseline goes out.
        let hidden = cursor_and_palette_restore_sequence(
            CursorStyle {
                shape: CursorShape::Hidden,
                blinking: false,
            },
            &term::color::Colors::default(),
        );
        assert_eq!(hidden, PALETTE_RESETS, "{hidden:?}");
    }

    #[test]
    fn cursor_and_palette_restore_emits_only_the_repainted_colors() {
        use alacritty_terminal::vte::ansi::{NamedColor, Rgb};

        let mut colors = term::color::Colors::default();
        colors[3usize] = Some(Rgb {
            r: 0x12,
            g: 0xab,
            b: 0x00,
        });
        colors[NamedColor::Foreground] = Some(Rgb {
            r: 0xff,
            g: 0xff,
            b: 0xff,
        });
        colors[NamedColor::Background] = Some(Rgb {
            r: 0x00,
            g: 0x00,
            b: 0x08,
        });
        colors[NamedColor::Cursor] = Some(Rgb {
            r: 0xde,
            g: 0xad,
            b: 0x00,
        });

        let seq = cursor_and_palette_restore_sequence(
            alacritty_terminal::vte::ansi::CursorStyle::default(),
            &colors,
        );
        assert_eq!(
            seq,
            format!(
                "\x1b[2 q{PALETTE_RESETS}\x1b]4;3;rgb:12/ab/00\x1b\\\x1b]10;rgb:ff/ff/ff\x1b\\\x1b]11;rgb:00/00/08\x1b\\\x1b]12;rgb:de/ad/00\x1b\\"
            ),
            "{seq:?}"
        );
        // Every other index stayed `None`, so no other diff may be named. The
        // `104` in the leading resets does not count: a diff is `OSC 4` with an
        // index, and this matches the parameter separator to exclude it.
        assert_eq!(seq.matches("\x1b]4;").count(), 1, "{seq:?}");
    }

    #[test]
    fn a_replay_carries_the_childs_cursor_shape_and_palette() {
        // End to end through the real replay path: a child sets a beam cursor and
        // repaints one palette slot, and the bytes a reconnecting client receives
        // put both back.
        let mut terminal = TerminalState::new(6, 20, 100);
        terminal.process(b"\x1b[5 q\x1b]4;9;rgb:aa/bb/cc\x1b\\\x1b]12;rgb:01/02/03\x1b\\hello");
        let replay = terminal.reconnect_repaint();
        let replay = String::from_utf8_lossy(&replay);
        assert!(replay.contains("\x1b[5 q"), "{replay:?}");
        assert!(replay.contains("\x1b]4;9;rgb:aa/bb/cc\x1b\\"), "{replay:?}");
        assert!(replay.contains("\x1b]12;rgb:01/02/03\x1b\\"), "{replay:?}");
        // And the baseline travels ahead of the diffs, so a palette the client
        // still carries from before the reset is scrubbed first.
        assert!(replay.contains(PALETTE_RESETS), "{replay:?}");
    }

    // The receiving terminal folds 1000/1002/1003 into ONE active mouse protocol
    // and a disable of any of them clears it, so a disable emitted after the
    // enable silently undoes it. Pin the ordering: every disable in the tracking
    // family must precede every enable.
    #[test]
    fn mode_restore_sequence_enables_mouse_tracking_after_its_disables() {
        for (flag, enable) in [
            (TermMode::MOUSE_REPORT_CLICK, "\x1b[?1000h"),
            (TermMode::MOUSE_DRAG, "\x1b[?1002h"),
            (TermMode::MOUSE_MOTION, "\x1b[?1003h"),
        ] {
            let seq = mode_restore_sequence(flag);
            let enable_at = seq.find(enable).unwrap_or_else(|| {
                panic!("{enable:?} missing from {seq:?}");
            });
            for disable in ["\x1b[?1000l", "\x1b[?1002l", "\x1b[?1003l"] {
                if let Some(at) = seq.find(disable) {
                    assert!(
                        at < enable_at,
                        "{disable:?} must precede {enable:?} in {seq:?}",
                    );
                }
            }
            // Exactly one tracking mode is enabled, so nothing can re-escalate
            // or downgrade it after the fact.
            let enables = ["\x1b[?1000h", "\x1b[?1002h", "\x1b[?1003h"]
                .iter()
                .filter(|e| seq.contains(**e))
                .count();
            assert_eq!(enables, 1, "{seq:?}");
        }
    }

    #[test]
    fn scroll_region_with_bottom_margin_still_captures_scrollback() {
        // Agent CLIs pin a status bar by setting a DECSTBM scroll region with a
        // bottom margin (e.g. ESC[1;4r on a 5-row screen). A top-anchored region
        // (scroll_top == 0) must still feed scrollback so PgUp/PgDn/mouse-wheel
        // scrollback keeps working, matching xterm/alacritty/wezterm behavior.
        let mut terminal = TerminalState::with_scrollback(5, 20, 100);
        // Set a top-anchored scroll region with a bottom margin: rows 1..4,
        // leaving row 5 pinned as a status bar.
        terminal.process(b"\x1b[1;4r");
        // Home the cursor inside the region.
        terminal.process(b"\x1b[H");
        for i in 0..12 {
            terminal.process(format!("e{i}\r\n").as_bytes());
        }

        // Lines that scroll off the top of the region must be captured.
        assert!(
            terminal.term.grid().history_size() > 0,
            "scroll region with a bottom margin must still feed scrollback, got {}",
            terminal.term.grid().history_size()
        );

        let history = terminal.term.grid().history_size();
        terminal.set_scrollback(history);
        let snapshot = terminal.snapshot();
        let lines = viewport_lines(&snapshot);
        assert!(
            lines.iter().any(|line| line.contains("e0")),
            "an early line should be visible after scrolling back, got:\n{lines:#?}"
        );
    }

    #[test]
    fn reconnect_repaint_round_trips_through_a_fresh_terminal() {
        let mut src = TerminalState::with_scrollback(4, 20, 1000);
        for i in 0..12 {
            src.process(format!("line{i}\r\n").as_bytes());
        }
        let replay = src.reconnect_repaint();

        // Feeding the replay into a fresh terminal of the same size must rebuild
        // the same grid, proven by idempotence: the rebuilt terminal's own
        // replay is byte-identical, and the scrollback is repopulated.
        let mut dst = TerminalState::with_scrollback(4, 20, 1000);
        dst.process(&replay);

        assert!(
            dst.term.grid().history_size() > 0,
            "replay must rebuild scrollback in a fresh terminal"
        );
        assert_eq!(
            src.reconnect_repaint(),
            dst.reconnect_repaint(),
            "reconnect repaint is stable across a round-trip",
        );
    }

    #[test]
    fn reconnect_repaint_round_trips_tall_buffer_with_bottom_cursor() {
        // Reproduces the web re-attach symptom: an agent with lots of scrollback
        // and a bottom-anchored input prompt. The replay must reproduce the
        // prompt on the bottom row with the cursor inside it, not shifted up into
        // the conversation history. A non-multiple-of-rows history (29 lines into
        // a 6-row screen) also stresses the scrollback window-walk boundary.
        let mut src = TerminalState::with_scrollback(6, 20, 100);
        for i in 0..29 {
            src.process(format!("hist{i}\r\n").as_bytes());
        }
        // Draw a bottom-row prompt and leave the cursor just after it.
        src.process(b"\x1b[6;1H\x1b[2K> ");

        let src_snap = src.snapshot();
        assert_eq!(
            src_snap.cursor,
            Some(SnapshotCursor { row: 5, col: 2 }),
            "precondition: cursor sits just after the bottom-row prompt"
        );

        let replay = src.reconnect_repaint();
        let mut dst = TerminalState::with_scrollback(6, 20, 100);
        dst.process(&replay);
        let dst_snap = dst.snapshot();

        assert_eq!(
            dst_snap.cursor, src_snap.cursor,
            "cursor must round-trip to the same viewport row/col"
        );

        // Every visible row must round-trip identically (the symptom is the
        // bottom-anchored prompt shifting up into the conversation history).
        let row_text = |snap: &TerminalSnapshot, row: u16| -> String {
            let mut cells: Vec<_> = snap.cells.iter().filter(|c| c.row == row).collect();
            cells.sort_by_key(|c| c.col);
            cells
                .iter()
                .map(|c| c.symbol.as_str())
                .collect::<String>()
                .trim_end()
                .to_string()
        };
        for row in 0..src_snap.rows {
            assert_eq!(
                row_text(&dst_snap, row),
                row_text(&src_snap, row),
                "visible row {row} must round-trip identically"
            );
        }
    }

    #[test]
    fn reconnect_repaint_cursor_in_range_when_scrolled_back() {
        let mut terminal = TerminalState::with_scrollback(4, 20, 1000);
        for i in 0..12 {
            terminal.process(format!("line{i}\r\n").as_bytes());
        }
        // The operator scrolls into history; a web client connecting now must
        // still place the cursor within the live screen, not at an offset row.
        terminal.set_scrollback(terminal.term.grid().history_size());
        let replay = String::from_utf8(terminal.reconnect_repaint()).unwrap();

        // Inspect the trailing cursor-restore CUP (\x1b[<row>;<col>H), if present.
        // The previous code added the live display offset and emitted an
        // out-of-range row (e.g. \x1b[7;1H on a 4-row screen).
        if let Some(idx) = replay.rfind("\x1b[") {
            let tail = &replay[idx + 2..];
            if let Some(h) = tail.find('H') {
                let row: usize = tail[..h].split(';').next().unwrap().parse().unwrap();
                assert!(row <= 4, "cursor row {row} must be within the 4-row screen");
            }
        }
    }

    #[test]
    fn reconnect_repaint_preserves_soft_wrap() {
        let mut src = TerminalState::with_scrollback(4, 8, 1000);
        // 12 chars into an 8-col terminal soft-wraps across two grid rows.
        src.process(b"ABCDEFGHIJKL");
        let has_wrap = |t: &TerminalState| {
            (t.term.grid().topmost_line().0..=t.term.grid().bottommost_line().0).any(|l| {
                t.term.grid()[Line(l)][Column(7)]
                    .flags
                    .contains(Flags::WRAPLINE)
            })
        };
        assert!(
            has_wrap(&src),
            "precondition: source has a soft-wrapped row"
        );

        let replay = src.reconnect_repaint();
        let mut dst = TerminalState::with_scrollback(4, 8, 1000);
        dst.process(&replay);

        // The soft wrap must survive the round-trip (rebuilt via the client's
        // autowrap), not degrade into a hard line break.
        assert!(has_wrap(&dst), "soft wrap must survive the round-trip");
        assert_eq!(src.reconnect_repaint(), dst.reconnect_repaint());
    }

    #[test]
    fn reconnect_repaint_keeps_columns_after_tabs_and_emoji() {
        let mut src = TerminalState::with_scrollback(4, 40, 100);
        // Tabs stop every 8 columns: a@0, b@8, c@16.
        src.process(b"a\tb\tc");
        // U+2705 is two cells wide here, the count the browser's xterm must
        // share for the replay and the live stream to land in the same columns.
        src.process("\r\n\u{2705}X".as_bytes());
        let replay = src.reconnect_repaint();
        assert!(
            !replay.contains(&b'\t'),
            "replay must not emit a raw tab: the client would re-interpret it and drift columns"
        );

        let mut dst = TerminalState::with_scrollback(4, 40, 100);
        dst.process(&replay);
        let snap = dst.snapshot();
        let at = |row: u16, col: u16| {
            snap.cells
                .iter()
                .find(|c| c.row == row && c.col == col)
                .map(|c| c.symbol.as_str())
        };
        // Columns must line up after the round-trip: emitting the raw tab AND
        // the fill spaces would double-advance the cursor (b would drift to
        // col 14, c to col 22).
        assert_eq!(at(0, 0), Some("a"));
        assert_eq!(at(0, 8), Some("b"));
        assert_eq!(at(0, 16), Some("c"));
        assert_eq!(at(1, 0), Some("\u{2705}"));
        assert_eq!(at(1, 2), Some("X"));
    }

    #[test]
    fn clamp_replay_top_bounds_history() {
        // Within the cap: start at the real buffer top (4-row screen, bottom = 3).
        assert_eq!(clamp_replay_top(-50, 3), -50);
        // Beyond the cap: pull down to keep the most recent lines only.
        assert_eq!(
            clamp_replay_top(-200_000, 3),
            4 - MAX_RECONNECT_REPLAY_LINES
        );
        // Exactly at the cap boundary is not truncated.
        let exact = 4 - MAX_RECONNECT_REPLAY_LINES;
        assert_eq!(clamp_replay_top(exact, 3), exact);
    }

    #[test]
    fn reconnect_repaint_preserves_cursor_position() {
        let mut terminal = TerminalState::with_scrollback(5, 20, 100);
        terminal.process(b"abc");
        terminal.process(b"\x1b[3;5H"); // move cursor to row 3, col 5 (1-based)

        let replay = String::from_utf8(terminal.reconnect_repaint()).unwrap();
        // The cursor position is the last thing painted; only the mode-restore
        // block and the cursor/palette baseline (neither of which moves the
        // cursor) follow it.
        let modes = mode_restore_sequence(*terminal.term.mode());
        let cursor_and_palette = cursor_and_palette_restore_sequence(
            terminal.term.cursor_style(),
            terminal.term.colors(),
        );
        assert!(
            replay.ends_with(&format!("\x1b[3;5H{modes}{cursor_and_palette}")),
            "replay should restore the cursor position; full replay: {replay:?}"
        );
    }

    #[test]
    fn scrollback_offset_accessor_matches_grid_state() {
        let mut terminal = TerminalState::with_scrollback(3, 16, 100);
        terminal.process(b"one\r\ntwo\r\nthree\r\nfour\r\n");

        assert_eq!(terminal.scrollback_offset(), 0);

        terminal.set_scrollback(2);

        assert_eq!(terminal.scrollback_offset(), 2);
    }

    #[test]
    fn a_scroll_step_clamps_to_the_available_history() {
        // Both `set_scrollback` and `scroll` clamp to however much history the
        // grid actually holds, so a seeded offset is NOT evidence that a
        // further step of a given size is reachable. This is stated here
        // because a TUI test relied on the opposite: it seeded 10 rows of
        // scrollback while `seq` was still streaming (line buffered, so the
        // lines land as many small writes), and when the poll happened to land
        // with only 12 rows of history the seed succeeded at 10 while the
        // 3-line wheel step could only reach 12, not 13. Roughly 1 run in 40.
        //
        // 35 lines into a 24-row grid leaves 12 rows above the screen, which is
        // exactly the band that reproduced it, so the numbers below are the
        // measured shape of that failure rather than an invented one.
        //
        // Be honest about what this pins: it characterises the DEPENDENCY, not
        // dux logic. Deleting dux's own redundant clamp leaves this test still
        // passing (measured), because the terminal library clamps first; it is
        // kept because the scrolling helper depends on that behaviour and a
        // dependency bump that loosened it would be caught here. It also drives
        // `TerminalState` directly, so it skips the PtyClient/reader layer where
        // the original flake actually lived.
        let mut terminal = TerminalState::with_scrollback(24, 80, 12);
        for n in 1..=60 {
            terminal.process(format!("{n}\r\n").as_bytes());
        }

        terminal.set_scrollback(10);
        assert_eq!(
            terminal.scrollback_offset(),
            10,
            "12 rows of history must accept a seed of 10"
        );

        terminal.scroll(crate::pty::ScrollDirection::Up, 3);
        assert_eq!(
            terminal.scrollback_offset(),
            12,
            "a 3-line step from 10 must CLAMP at the 12 rows of history \
             available, not reach 13"
        );

        // And the clamp is the history depth, not the step size: from the top
        // there is nowhere further to go.
        terminal.scroll(crate::pty::ScrollDirection::Up, 3);
        assert_eq!(terminal.scrollback_offset(), 12);
    }

    #[test]
    fn osc_color_queries_produce_terminal_replies() {
        let mut terminal = TerminalState::with_scrollback(3, 16, 100);

        let response = terminal.process(b"\x1b]11;?\x07");
        let response = String::from_utf8(response).expect("color query response should be utf-8");

        assert!(
            response.contains("\x1b]11;rgb:0000/0000/0000"),
            "expected background color response, got: {response:?}"
        );
    }

    #[test]
    fn snapshot_preserves_ansi_background_colors() {
        let mut terminal = TerminalState::with_scrollback(2, 8, 100);
        terminal.process(b"\x1b[48;5;238mX\x1b[0m\x1b[48;2;10;20;30mY\x1b[0m");

        let snapshot = terminal.snapshot();
        let x = snapshot
            .cells
            .iter()
            .find(|cell| cell.symbol == "X")
            .expect("expected cell for X");
        let y = snapshot
            .cells
            .iter()
            .find(|cell| cell.symbol == "Y")
            .expect("expected cell for Y");

        assert_eq!(x.bg, CellColor::Indexed(238));
        assert_eq!(y.bg, CellColor::Rgb(10, 20, 30));
    }

    #[test]
    fn preserves_rich_parent_term_values() {
        assert_eq!(
            resolve_term_from_parent(Some(OsStr::new("tmux-256color"))),
            "tmux-256color"
        );
        assert_eq!(
            resolve_term_from_parent(Some(OsStr::new("xterm-kitty"))),
            "xterm-kitty"
        );
    }

    #[test]
    fn falls_back_to_xterm_256color_for_missing_or_low_capability_terms() {
        assert_eq!(resolve_term_from_parent(None), "xterm-256color");
        assert_eq!(
            resolve_term_from_parent(Some(OsStr::new(""))),
            "xterm-256color"
        );
        assert_eq!(
            resolve_term_from_parent(Some(OsStr::new("dumb"))),
            "xterm-256color"
        );
        assert_eq!(
            resolve_term_from_parent(Some(OsStr::new("vt100"))),
            "xterm-256color"
        );
    }

    /// A reader that fails on its first read, so the error path can be driven
    /// without waiting for a real PTY to break.
    struct FailingReader;

    impl std::io::Read for FailingReader {
        fn read(&mut self, _buf: &mut [u8]) -> std::io::Result<usize> {
            Err(std::io::Error::other("input/output error"))
        }
    }

    /// A reader already at end of input: the ordinary way a PTY's read side ends.
    struct EofReader;

    impl std::io::Read for EofReader {
        fn read(&mut self, _buf: &mut [u8]) -> std::io::Result<usize> {
            Ok(0)
        }
    }

    /// A probed reader-loop state and the flags and writer queue it publishes to.
    type ReaderLoopProbe = (
        ReaderLoopState,
        Arc<AtomicBool>,
        Arc<OnceLock<String>>,
        std::sync::mpsc::Receiver<PtyWriteMsg>,
    );

    /// Build a reader-loop state around fresh flags, and hand back the flags the
    /// loop is expected to publish.
    fn reader_loop_probe() -> ReaderLoopProbe {
        let exited = Arc::new(AtomicBool::new(false));
        let read_error: Arc<OnceLock<String>> = Arc::new(OnceLock::new());
        let (writer_tx, writer_rx) = std::sync::mpsc::sync_channel(64);
        let state = ReaderLoopState {
            terminal: Arc::new(Mutex::new(TerminalState::new(24, 80, 100))),
            writer_tx,
            exited: Arc::clone(&exited),
            exited_at: Arc::new(OnceLock::new()),
            read_error: Arc::clone(&read_error),
            label: "\"probe\" in /tmp".to_string(),
            has_output: Arc::new(AtomicBool::new(false)),
            dirty: Arc::new(AtomicBool::new(false)),
            received_data: Arc::new(AtomicBool::new(false)),
            subscribers: Arc::new(Mutex::new(Vec::new())),
            attention_bell: Arc::new(AtomicBool::new(false)),
            attention_notify: Arc::new(AtomicBool::new(false)),
            progress: Arc::new(Mutex::new(None)),
            passthrough: Arc::new(Mutex::new(VecDeque::new())),
            track_agent_signals: true,
            conversation_reports: Arc::new(Mutex::new(VecDeque::new())),
            conversation_reports_of: None,
            program_status: crate::program_status::SharedProgramStatus::default(),
            answers_status_question: false,
            unreaped_child: Arc::new(AtomicU32::new(0)),
        };
        // The receiver is handed back so the writer channel is not hung up under
        // the loop.
        (state, exited, read_error, writer_rx)
    }

    /// A read error and a clean end of input both stop the reader and both mark
    /// the PTY exited, but only one of them means the child closed its end. The
    /// error is recorded so the exit can be reported honestly: after one there is
    /// no exit status to report, and the process dux kills next may have been
    /// perfectly healthy.
    #[test]
    fn a_read_error_is_recorded_apart_from_a_clean_end_of_input() {
        let (state, exited, read_error, _writer_rx) = reader_loop_probe();
        PtyClient::reader_loop(Box::new(FailingReader), &state);
        assert!(
            exited.load(Ordering::Acquire),
            "a failed read still ends the PTY's read side"
        );
        assert_eq!(
            read_error.get().map(String::as_str),
            Some("input/output error"),
            "the error that ended the read side must be kept, not discarded"
        );

        let (state, exited, read_error, _writer_rx) = reader_loop_probe();
        PtyClient::reader_loop(Box::new(EofReader), &state);
        assert!(exited.load(Ordering::Acquire));
        assert_eq!(
            read_error.get(),
            None,
            "an ordinary end of input is not an error and must not read as one"
        );
    }

    /// A reader that hands out one chunk per read, then reaches end of input.
    struct ChunkReader(VecDeque<Vec<u8>>);

    impl std::io::Read for ChunkReader {
        fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
            let Some(chunk) = self.0.pop_front() else {
                return Ok(0);
            };
            buf[..chunk.len()].copy_from_slice(&chunk);
            Ok(chunk.len())
        }
    }

    /// Run the reader loop over `chunks` and return what it wrote back to the
    /// program, and the records it kept.
    fn run_reader(
        chunks: &[&[u8]],
        configure: impl FnOnce(&mut ReaderLoopState),
    ) -> (String, crate::program_status::ProgramStatus) {
        let (mut state, _exited, _read_error, writer_rx) = reader_loop_probe();
        configure(&mut state);
        let reader = ChunkReader(chunks.iter().map(|chunk| chunk.to_vec()).collect());
        PtyClient::reader_loop(Box::new(reader), &state);
        let mut written = Vec::new();
        for message in writer_rx.try_iter() {
            if let PtyWriteMsg::Bytes(bytes) = message {
                written.extend(bytes);
            }
        }
        (
            String::from_utf8_lossy(&written).into_owned(),
            state.program_status.current(),
        )
    }

    fn answering(state: &mut ReaderLoopState) {
        state.answers_status_question = true;
    }

    const SUPPORT_REPLY: &str =
        "\x1b]7501;?:states=idle,working,done,blocked,error:kinds=permission,question,auth";

    /// A program that asks whether the terminal speaks OSC 7501 sends a device
    /// attributes query right after: if that answer comes first, it concludes the
    /// terminal does not. So the 7501 answer must leave before it, in the same
    /// write when they came in the same read, and replies to queries before the
    /// question keep their place. An open synchronized update (`CSI ? 2026 h`)
    /// holds the emulator's own answers back until it ends; the 7501 answer does
    /// not wait for it. A question in a tmux envelope is answered too, since the
    /// emulator answers the wrapped queries beside it.
    #[test]
    fn the_status_question_is_answered_in_arrival_order() {
        let cases: &[(&[&[u8]], String)] = &[
            (
                &[b"\x1b]7501;?\x1b\\\x1b[c"],
                format!("{SUPPORT_REPLY}\x1b\\\x1b[?6c"),
            ),
            (
                &[b"\x1b[?2026h\x1b[c\x1b]7501;?\x07\x1b[?2026l"],
                format!("{SUPPORT_REPLY}\x07\x1b[?6c"),
            ),
            (
                &[b"\x1bPtmux;\x1b\x1b[c\x1b\x1b]7501;?\x07\x1b\x1b[6n\x1b\\"],
                format!("\x1b[?6c{SUPPORT_REPLY}\x07\x1b[1;1R"),
            ),
            (
                &[b"\x1b[c\x1b]7501;?\x07\x1b[6n"],
                format!("\x1b[?6c{SUPPORT_REPLY}\x07\x1b[1;1R"),
            ),
            (
                &[b"\x1b]75", b"01;?\x1b", b"\\\x1b[c"],
                format!("{SUPPORT_REPLY}\x1b\\\x1b[?6c"),
            ),
        ];
        for (chunks, expected) in cases {
            assert_eq!(&run_reader(chunks, answering).0, expected, "{chunks:?}");
        }
    }

    #[test]
    fn the_status_question_goes_unanswered_unless_the_spawn_chose_to() {
        assert_eq!(
            run_reader(&[b"\x1b]7501;?\x07\x1b[c"], |_| {}).0,
            "\x1b[?6c"
        );
    }

    #[test]
    fn a_report_is_kept_and_nothing_of_it_is_written_back() {
        let report = b"\x1b]7501;state=done:app=grok:msg=VHVybiBjb21wbGV0ZSBpbiAwLjNzLg==\x1b\\";
        let (written, status) = run_reader(&[report], answering);
        assert_eq!(written, "");
        let record = status.get(None).expect("the root record");
        assert_eq!(
            record
                .msg()
                .map(crate::program_status::ReportedText::as_str),
            Some("Turn complete in 0.3s.")
        );
        assert_eq!(status.app_of(None), Some("grok"));
    }

    #[test]
    fn the_end_of_input_ends_running_records_and_a_split_reset_empties_them() {
        let (_, status) = run_reader(
            &[
                b"\x1b]7501;state=working:id=w\x07",
                b"\x1b]7501;state=blocked:id=b\x07\x1b]7501;state=done:id=d\x07",
            ],
            |_| {},
        );
        let left: Vec<_> = status
            .records()
            .map(crate::program_status::ProgramRecord::id)
            .collect();
        assert_eq!(left, vec![Some("d")]);

        let (_, status) = run_reader(&[b"\x1b]7501;state=done\x07\x1b", b"c"], |_| {});
        assert!(status.is_empty());
        assert!(status.has_reported());
    }

    /// A prompt start between other output ends the working and blocked records
    /// it follows and none that come after it, with the program still running.
    #[test]
    fn a_prompt_start_in_the_middle_of_the_output_ends_running_records() {
        let (state, _exited, _read_error, _writer_rx) = reader_loop_probe();
        let mut scanner = crate::attention::AttentionScanner::new().reading_status();
        let mut overflow_seen = 0;
        let read: &[u8] =
            b"out\x1b]7501;state=working:id=w\x07more\x1b]7501;state=blocked:id=b\x07\
            text\x1b]133;A\x07$ \x1b]7501;state=working:id=after\x07tail";
        let answers = state.scan_signals(&mut scanner, &mut overflow_seen, read);
        assert!(answers.is_empty());
        let status = state.program_status.current();
        let left: Vec<_> = status
            .records()
            .map(crate::program_status::ProgramRecord::id)
            .collect();
        assert_eq!(left, vec![Some("after")]);
    }

    /// The spawn decides whether the support question is answered: an agent
    /// tab's terminal echoes the answer it got, a companion terminal's has none.
    #[test]
    fn the_spawn_options_decide_whether_the_status_question_is_answered() {
        let echoed = |answers: bool| {
            let args = vec![
                "-c".to_string(),
                "printf '\\033]7501;?\\007\\033[c'; sleep 5".to_string(),
            ];
            let client = PtyClient::spawn_with_env_opts(
                "/bin/sh",
                &args,
                Path::new("."),
                5,
                120,
                100,
                PtySpawnOptions {
                    env: &[],
                    track_agent_signals: true,
                    conversation_reports_of: None,
                    answers_status_question: answers,
                    identity: &crate::term_identity::TerminalIdentity::default(),
                    agent_environment: None,
                },
            )
            .expect("spawn pty");
            let deadline = Instant::now() + Duration::from_secs(10);
            loop {
                let screen = client.visible_text_excerpt(usize::MAX);
                if screen.contains("6c") {
                    break screen.contains("states=idle");
                }
                assert!(
                    Instant::now() < deadline,
                    "no answer was echoed: {screen:?}"
                );
                thread::sleep(Duration::from_millis(10));
            }
        };
        assert!(echoed(true), "an agent tab answers");
        assert!(!echoed(false), "a companion terminal does not");
    }

    fn spawn_status_reporter(script: &str) -> PtyClient {
        let args = vec!["-c".to_string(), script.to_string()];
        PtyClient::spawn_with_env("/bin/sh", &args, Path::new("."), 5, 40, 100, &[])
            .expect("spawn pty")
    }

    /// Each launch keeps its own records, read without waiting on the terminal,
    /// and copied only when they changed.
    #[test]
    fn a_launch_reports_its_status_to_a_reader_that_never_waits_on_the_screen() {
        let client = spawn_status_reporter(
            "printf '\\033]7501;state=working:app=opencode\\033\\\\'; sleep 5",
        );
        let deadline = Instant::now() + Duration::from_secs(10);
        let status = loop {
            if let Some(status) = client.program_status_since(0) {
                break status;
            }
            assert!(Instant::now() < deadline, "no status arrived");
            thread::sleep(Duration::from_millis(10));
        };
        assert_eq!(status.app_of(None), Some("opencode"));
        assert_eq!(client.program_status_since(status.generation()), None);

        let terminal = Arc::clone(&client.terminal);
        let (held_tx, held_rx) = std::sync::mpsc::channel();
        let holder = thread::spawn(move || {
            let _guard = terminal.lock().expect("terminal lock");
            held_tx.send(()).expect("the test waits");
            thread::sleep(Duration::from_secs(2));
        });
        held_rx.recv().expect("the holder took the lock");
        let started = Instant::now();
        assert!(client.program_status().has_reported());
        assert!(client.program_status_since(0).is_some());
        assert!(started.elapsed() < Duration::from_secs(1));
        holder.join().expect("holder thread");

        let next = spawn_status_reporter("sleep 5");
        assert_eq!(
            next.program_status(),
            crate::program_status::ProgramStatus::default()
        );
    }

    #[test]
    fn apply_terminal_env_sets_expected_term_override() {
        let mut cmd = CommandBuilder::new("printf");
        apply_terminal_env_from_parent(
            &mut cmd,
            Some(OsStr::new("vt100")),
            Some(OsStr::new("truecolor")),
        );

        assert_eq!(
            cmd.get_env("TERM").and_then(|value| value.to_str()),
            Some("xterm-256color")
        );
        assert_eq!(
            cmd.get_env("COLORTERM").and_then(|value| value.to_str()),
            Some("truecolor")
        );
    }

    #[test]
    fn a_child_inherits_no_conversation_mark_unless_env_sets_one() {
        let mut inherited = CommandBuilder::new("printf");
        inherited.env("OSC7577_TOKEN", "outer-secret");
        inherited.env("CLAUDE_CODE_SESSION_ID", "outer-conversation");
        inherited.env("DUX_REPORT_SOCKET", "/outer/socket");
        inherited.env("DUX_HOME", "/kept");
        let env = vec![(
            "CLAUDE_CODE_SESSION_ID".to_string(),
            "chosen-in-env".to_string(),
        )];
        let (cmd, _) = pty_command_from(
            inherited,
            &[],
            Path::new("/"),
            &env,
            &crate::term_identity::TerminalIdentity::default(),
            None,
            &["DUX_REPORT_SOCKET".into()],
        );
        let seen = |name: &str| cmd.get_env(name).and_then(|value| value.to_str());
        assert_eq!(seen("OSC7577_TOKEN"), None);
        assert_eq!(seen("DUX_REPORT_SOCKET"), None);
        assert_eq!(seen("CLAUDE_CODE_SESSION_ID"), Some("chosen-in-env"));
        assert_eq!(seen("DUX_HOME"), Some("/kept"));
    }

    #[test]
    fn an_agent_launch_drops_held_back_variables_and_names_them_without_values() {
        let seeded = [
            ("ANTHROPIC_API_KEY", "value-a"),
            ("OPENAI_API_KEY", "value-o"),
            ("AWS_SECRET", "value-s"),
            ("GH_TOKEN", "value-g"),
            ("PATH", "/bin"),
            ("CLAUDE_CODE_SESSION_ID", "value-m"),
        ];
        let mut inherited = CommandBuilder::new("printf");
        let names: Vec<std::ffi::OsString> =
            seeded.iter().map(|(name, _)| (*name).into()).collect();
        for (name, value) in seeded {
            inherited.env(name, value);
        }
        let provider = crate::config::ProviderCommandConfig {
            command: "claude".to_string(),
            ..Default::default()
        };
        let allowed = crate::agent_environment::AgentEnvironment::new(
            &crate::config::AgentEnvironmentConfig::default(),
            &provider,
        );
        let env = vec![("GH_TOKEN".to_string(), "from-env".to_string())];
        let (cmd, held) = pty_command_from(
            inherited,
            &[],
            Path::new("/"),
            &env,
            &crate::term_identity::TerminalIdentity::default(),
            Some(&allowed),
            &names,
        );
        let seen = |name: &str| cmd.get_env(name).and_then(|value| value.to_str());
        assert_eq!(seen("ANTHROPIC_API_KEY"), Some("value-a"));
        assert_eq!(seen("OPENAI_API_KEY"), None);
        assert_eq!(seen("AWS_SECRET"), None);
        assert_eq!(seen("PATH"), Some("/bin"));
        assert_eq!(
            seen("GH_TOKEN"),
            Some("from-env"),
            "[env] passes whatever the groups say"
        );
        assert_eq!(held, ["AWS_SECRET", "OPENAI_API_KEY"]);
        assert!(
            !held.iter().any(|name| name.contains("value-")),
            "names only"
        );
    }

    #[test]
    fn a_launchs_environment_leaves_out_what_is_held_back_and_holds_what_env_sets() {
        let mut inherited = CommandBuilder::new("printf");
        let seeded = [
            ("PATH", "/bin"),
            ("OPENCODE_CONFIG_DIR", "/held/back"),
            ("AWS_SECRET", "value-s"),
            ("XDG_CONFIG_HOME", "/inherited/config"),
        ];
        for (name, value) in seeded {
            inherited.env(name, value);
        }
        let names: Vec<std::ffi::OsString> =
            seeded.iter().map(|(name, _)| (*name).into()).collect();
        let provider = crate::config::ProviderCommandConfig {
            command: "opencode".to_string(),
            ..Default::default()
        };
        let groups = crate::config::AgentEnvironmentConfig {
            cli_variables: false,
            ..Default::default()
        };
        let allowed = crate::agent_environment::AgentEnvironment::new(&groups, &provider);
        let env = vec![("XDG_CONFIG_HOME".to_string(), "/from/env".to_string())];
        let got = environment_of(
            inherited,
            Path::new("/work"),
            &env,
            &crate::term_identity::TerminalIdentity::default(),
            Some(&allowed),
            &names,
        );
        let seen = |name: &str| {
            got.iter()
                .find(|(set, _)| set == name)
                .map(|(_, value)| value.to_str().expect("text"))
        };
        assert_eq!(seen("PATH"), Some("/bin"));
        assert_eq!(seen("OPENCODE_CONFIG_DIR"), None);
        assert_eq!(seen("AWS_SECRET"), None);
        assert_eq!(seen("XDG_CONFIG_HOME"), Some("/from/env"));
        assert_eq!(seen("PWD"), Some("/work"));
    }

    /// A Codex launch inheriting `names`, with the default groups: what it got
    /// and the names dux shows as held back.
    fn codex_launch(names: &[std::ffi::OsString]) -> (CommandBuilder, Vec<String>) {
        let mut inherited = CommandBuilder::new("printf");
        for name in names {
            inherited.env(name, "value");
        }
        let provider = crate::config::ProviderCommandConfig {
            command: "codex".to_string(),
            ..Default::default()
        };
        let allowed = crate::agent_environment::AgentEnvironment::new(
            &crate::config::AgentEnvironmentConfig::default(),
            &provider,
        );
        pty_command_from(
            inherited,
            &[],
            Path::new("/"),
            &[],
            &crate::term_identity::TerminalIdentity::default(),
            Some(&allowed),
            names,
        )
    }

    #[test]
    fn a_held_back_name_that_is_not_utf8_does_not_reach_the_cli() {
        use std::os::unix::ffi::OsStrExt;
        let name = OsStr::from_bytes(b"AWS_\xff");
        let (cmd, held) = codex_launch(&[name.to_os_string()]);
        assert_eq!(cmd.get_env(name), None);
        assert_eq!(held.len(), 1, "{held:?}");
    }

    #[test]
    fn a_conversation_mark_is_removed_and_never_named_as_held_back() {
        let marks = [
            "CLAUDE_CODE_SESSION_ID",
            "OSC7577_TOKEN",
            "DUX_REPORT_SOCKET",
        ];
        let (cmd, held) = codex_launch(&marks.map(std::ffi::OsString::from));
        for mark in marks {
            assert_eq!(cmd.get_env(mark), None, "{mark}");
        }
        assert_eq!(held, Vec::<String>::new());
    }

    #[test]
    fn pwd_names_the_folder_the_cli_runs_in_and_not_the_one_dux_started_in() {
        let build = |env: &[(String, String)]| {
            let mut inherited = CommandBuilder::new("printf");
            inherited.env("PWD", "/where/dux/started");
            pty_command_from(
                inherited,
                &[],
                Path::new("/the/worktree"),
                env,
                &crate::term_identity::TerminalIdentity::default(),
                None,
                &[std::ffi::OsString::from("PWD")],
            )
            .0
        };
        assert_eq!(
            build(&[]).get_env("PWD").and_then(|v| v.to_str()),
            Some("/the/worktree")
        );
        let own = [("PWD".to_string(), "/chosen".to_string())];
        assert_eq!(
            build(&own).get_env("PWD").and_then(|v| v.to_str()),
            Some("/chosen"),
            "a PWD the person sets in [env] still wins"
        );
    }

    #[test]
    fn the_names_a_shell_sets_for_itself_are_removed_and_not_named() {
        let names = ["_", "SHLVL", "OLDPWD", "AWS_SECRET"];
        let (cmd, held) = codex_launch(&names.map(std::ffi::OsString::from));
        for name in names {
            assert_eq!(cmd.get_env(name), None, "{name}");
        }
        assert_eq!(held, ["AWS_SECRET"]);
    }

    #[test]
    fn apply_identity_env_sets_and_removes() {
        use std::ffi::OsString;

        let mut cmd = CommandBuilder::new("printf");
        // Seed the two variables the identity should scrub directly on the builder,
        // so the test never mutates (or races on) the process-wide environment.
        cmd.env("KITTY_TEST_MARKER", "1");
        cmd.env("TERM_PROGRAM", "iTerm.app");
        // A fabricated ambient snapshot for the prefix-expansion path (`KITTY_*`).
        let ambient: Vec<(OsString, OsString)> = vec![
            (OsString::from("KITTY_TEST_MARKER"), OsString::from("1")),
            (OsString::from("TERM_PROGRAM"), OsString::from("iTerm.app")),
        ];
        // TERM_PROGRAM is BOTH removed (an exact scrub entry) and set: remove runs
        // first, then set, so the forced value wins.
        let identity = crate::term_identity::TerminalIdentity {
            set: vec![("TERM_PROGRAM".to_string(), "ghostty".to_string())],
            remove: vec!["TERM_PROGRAM".to_string(), "KITTY_*".to_string()],
        };
        assert!(cmd.get_env("KITTY_TEST_MARKER").is_some());
        apply_identity_env_with(&mut cmd, &identity, &ambient);
        assert_eq!(
            cmd.get_env("TERM_PROGRAM").and_then(|v| v.to_str()),
            Some("ghostty"),
            "an overlapping remove+set resolves to the set value (set runs last)"
        );
        // The prefix `KITTY_*` scrubbed the concrete inherited variable.
        assert!(cmd.get_env("KITTY_TEST_MARKER").is_none());
    }

    #[test]
    fn spawn_with_env_passes_custom_environment() {
        let args = vec!["-c".to_string(), "printf \"$DUX_TEST_PTY_ENV\"".to_string()];
        let mut client = PtyClient::spawn_with_env(
            "/bin/sh",
            &args,
            Path::new("."),
            5,
            40,
            100,
            &[("DUX_TEST_PTY_ENV".to_string(), "visible".to_string())],
        )
        .expect("spawn pty");

        for _ in 0..20 {
            std::thread::sleep(std::time::Duration::from_millis(10));
            let snapshot = client.snapshot();
            if viewport_lines(&snapshot)
                .iter()
                .any(|line| line.contains("visible"))
            {
                let _ = client.try_wait();
                return;
            }
        }

        let snapshot = client.snapshot();
        panic!(
            "expected custom env output, got {:?}",
            viewport_lines(&snapshot)
        );
    }

    /// Wait, bounded, for a dropped client's reader thread to return. The
    /// reader ends only at end of input, which arrives once every holder of
    /// the PTY is gone, so this is how a test proves the drop's kill landed.
    /// `Drop` hands the join to the shared reaper rather than waiting, so the
    /// flag can still be false the instant `drop` returns.
    fn reader_exits_after_drop(exited: &AtomicBool) -> bool {
        let deadline = Instant::now() + std::time::Duration::from_secs(5);
        while !exited.load(Ordering::Acquire) {
            if Instant::now() >= deadline {
                return false;
            }
            thread::sleep(std::time::Duration::from_millis(5));
        }
        true
    }

    #[test]
    fn drop_returns_promptly_and_kills_child_so_its_reader_exits() {
        // The child sleeps far longer than the test. Drop must kill and reap it
        // and return promptly: it must NOT block until the child would have
        // exited on its own. The reader join happens on the shared reaper, so
        // the reader's exit is awaited afterwards rather than asserted at once.
        let args = vec!["-c".to_string(), "sleep 120".to_string()];
        let client =
            PtyClient::spawn("/bin/sh", &args, Path::new("."), 5, 40, 100).expect("spawn pty");

        // `exited` is set only by the reader thread, immediately before it
        // returns, so it outlives the client and reports the reader's end.
        let reader_exited = Arc::clone(&client.exited);

        let start = Instant::now();
        drop(client);
        let elapsed = start.elapsed();

        // A correct drop completes in well under 100ms; 3s is generous for a
        // heavily loaded CI host while still catching a genuine hang (e.g. a
        // drop that waits for the 120s child instead of killing it).
        assert!(
            elapsed < std::time::Duration::from_secs(3),
            "PtyClient::drop took {elapsed:?}; it must kill the child and return \
             promptly, not wait for the child to finish"
        );
        // A child left alive keeps the PTY open, so its reader never ends.
        assert!(
            reader_exits_after_drop(&reader_exited),
            "the reader thread never exited after drop, so the child was not killed"
        );
    }

    #[test]
    fn process_name_names_a_running_child() {
        let mut child = std::process::Command::new("sleep")
            .arg("30")
            .spawn()
            .expect("spawn sleep");
        // Until the child has exec'd, it still carries the test binary's name.
        let deadline = Instant::now() + Duration::from_secs(10);
        let mut name = process_name(child.id());
        while name.as_deref() != Some("sleep") && Instant::now() < deadline {
            std::thread::sleep(Duration::from_millis(10));
            name = process_name(child.id());
        }
        let _ = child.kill();
        let _ = child.wait();
        assert_eq!(
            name.as_deref(),
            Some("sleep"),
            "the child never reported its name within 10s of spawning"
        );
    }

    #[test]
    fn terminate_reaches_a_job_controlled_foreground_app() {
        // A companion terminal runs an interactive shell, which enables job
        // control and places each foreground command in its OWN process group.
        // `terminate()` must signal that foreground group, not only the shell's,
        // or a running app never receives SIGTERM on close/shutdown and the
        // close waits out the 30s without it ever being asked to exit.
        //
        // Proof: run a foreground `sleep` (which lands in its own group),
        // `terminate()`, and watch the terminal foreground return to the shell.
        // That return happens ONLY if sleep's own group was signaled: an
        // interactive shell ignores SIGTERM, so signaling just the shell's group
        // would leave sleep running with the foreground pinned to it, and the
        // assertion below would time out.
        let args = vec![
            "--norc".to_string(),
            "--noprofile".to_string(),
            "-i".to_string(),
        ];
        // bash unavailable on this host; skip.
        let Ok(client) = PtyClient::spawn("bash", &args, Path::new("."), 24, 80, 100) else {
            return;
        };
        let Some(child) = client.child_process_id() else {
            return;
        };

        client
            .write_bytes(b"sleep 30\n")
            .expect("write to the shell");

        // Wait until job control moves the foreground onto sleep's own group.
        let deadline = Instant::now() + std::time::Duration::from_secs(8);
        loop {
            match client.foreground_pgid() {
                Some(fg) if fg != child => break, // sleep owns the foreground group
                _ if Instant::now() >= deadline => return, // job control never engaged; skip
                _ => thread::sleep(std::time::Duration::from_millis(20)),
            }
        }

        client.terminate();

        // sleep dies from the foreground-group SIGTERM and the shell (which ignores
        // SIGTERM) reclaims the terminal foreground, so the foreground pgid returns
        // to the shell's own pid. `is_exited` is a safety valve so the test never
        // hangs if the whole thing tore down instead.
        let deadline = Instant::now() + std::time::Duration::from_secs(8);
        loop {
            if client.is_exited() || client.foreground_pgid() == Some(child) {
                break;
            }
            assert!(
                Instant::now() < deadline,
                "terminate() did not reach the foreground app's process group: the \
                 foreground sleep is still running after SIGTERM"
            );
            thread::sleep(std::time::Duration::from_millis(20));
        }
    }

    #[test]
    fn working_directory_follows_a_cd_typed_into_the_terminal() {
        // The journey: someone opens a terminal, types `cd` somewhere else, then
        // drops a file on it. The file must land where they actually ARE, not
        // where the terminal was opened. A shell's directory changes the moment
        // someone types `cd`, so the stored spawn directory is a fallback and
        // never the answer while the shell can be asked.
        let start = tempfile::tempdir().expect("start dir");
        let elsewhere = tempfile::tempdir().expect("elsewhere");
        let target = std::fs::canonicalize(elsewhere.path()).expect("canonicalize");
        let spawn_dir = std::fs::canonicalize(start.path()).expect("canonicalize");
        assert_ne!(spawn_dir, target);

        let args = vec![
            "--norc".to_string(),
            "--noprofile".to_string(),
            "-i".to_string(),
        ];
        // bash unavailable on this host; skip.
        let Ok(client) = PtyClient::spawn("bash", &args, start.path(), 24, 80, 100) else {
            return;
        };

        // The marker is split in the typed text so the shell's ECHO of the
        // command line cannot satisfy the wait: only the command's real output
        // spells it whole. Waiting on the child's own output is what makes this
        // deterministic rather than a sleep.
        client
            .write_bytes(format!("cd '{}' && echo arri''ved\n", target.display()).as_bytes())
            .expect("write to the shell");
        wait_for_viewport(&client, "arrived");

        let dir = client
            .working_directory()
            .open()
            .expect("pin the terminal's live working directory");
        assert_eq!(
            std::fs::canonicalize(dir.path()).expect("canonicalize"),
            target,
            "the drop destination was the spawn directory, not where the shell \
             actually is after the cd"
        );
    }

    #[test]
    fn terminate_ends_an_interactive_shell() {
        // An interactive shell deliberately ignores SIGTERM, so a graceful
        // shutdown that only sends SIGTERM can NEVER end a companion
        // terminal: the foreground app may die, but the shell survives and
        // the terminal always eats the full force-kill timeout ("0 terminals
        // exited successfully" on every shutdown). The signal that means
        // "your terminal is going away" is SIGHUP, what a real terminal
        // emulator delivers on close, and which shells answer by resending
        // HUP to their jobs and exiting. `terminate()` must send it too.
        let args = vec![
            "--norc".to_string(),
            "--noprofile".to_string(),
            "-i".to_string(),
        ];
        // bash unavailable on this host; skip.
        let Ok(mut client) = PtyClient::spawn("bash", &args, Path::new("."), 24, 80, 100) else {
            return;
        };

        // bash loses a SIGHUP that arrives while it is still starting up and then
        // waits at its prompt, so the signals go only to a shell that has run a
        // command. The marker is split in the typed text because the terminal
        // echoes typed input before bash reads it: only the command's own output
        // spells it whole.
        client
            .write_bytes(b"echo shell-''ready\n")
            .expect("write to the shell");
        wait_for_viewport(&client, "shell-ready");

        client.terminate();

        // The exit is read from the child's status, not from the end of the
        // terminal's output: a process another thread starts while this terminal
        // opens can inherit the terminal and keep that output open after bash
        // exits.
        let deadline = Instant::now() + std::time::Duration::from_secs(8);
        while client.try_wait().is_none() {
            assert!(
                Instant::now() < deadline,
                "terminate() did not end the interactive shell: it ignores \
                 SIGTERM, so the graceful path must also deliver SIGHUP"
            );
            thread::sleep(std::time::Duration::from_millis(20));
        }
    }

    #[test]
    fn try_wait_memoizes_the_reap_so_a_second_caller_still_sees_the_status() {
        // The raw `Child::try_wait` reaps the zombie and yields the status
        // EXACTLY ONCE; every later call returns `None`. Several engine call
        // sites poll the same client each tick (the exit prune, the shutdown
        // sweep, the terminating-PTY reaper), so without memoization whichever
        // one polls first silently steals the exit code from the rest, and the
        // exit message that needs it reports "unknown". `reaped_at` must be
        // stamped by that first observation and stay put.
        let args = vec!["-c".to_string(), "exit 7".to_string()];
        let mut client =
            PtyClient::spawn("/bin/sh", &args, Path::new("."), 5, 40, 100).expect("spawn pty");

        let deadline = Instant::now() + std::time::Duration::from_secs(3);
        while client.try_wait().is_none() {
            assert!(Instant::now() < deadline, "child did not exit in time");
            thread::sleep(std::time::Duration::from_millis(5));
        }

        let first = client
            .reaped_at()
            .expect("the reap instant must be stamped");
        for _ in 0..3 {
            let status = client.try_wait().expect("the status must be replayed");
            assert_eq!(status.exit_code(), 7, "the replayed status must be exact");
            assert!(!status.success());
            assert_eq!(
                client.reaped_at(),
                Some(first),
                "the reap instant must be the FIRST observation, not the latest poll"
            );
        }
    }

    #[test]
    fn grid_size_reports_the_spawn_geometry_and_follows_every_resize() {
        // The web layer puts this on the wire so a viewer can tell that the PTY
        // is sized for somebody else's window. It has to answer with the grid
        // the child is actually drawing for, which means it must move with
        // `resize` rather than reporting the size the PTY was spawned at.
        let client = PtyClient::spawn("cat", &[], Path::new("."), 5, 40, 100).expect("spawn");
        assert_eq!(
            client.grid_size(),
            Some((5, 40)),
            "the freshly spawned grid is the one the child was handed"
        );
        client.resize(31, 101).expect("resize the pty");
        assert_eq!(
            client.grid_size(),
            Some((31, 101)),
            "a viewer reading a stale grid would decide it agrees with the PTY \
             when it does not"
        );
    }

    #[test]
    fn resize_and_spawn_survive_a_degenerate_or_absurd_geometry() {
        // The emulator subtracts one from the width and allocates rows times
        // columns cells, so a zero-sized grid corrupts it and a 65535-square one
        // aborts the process on allocation. Whatever a caller hands over, the
        // grid lands inside the supported bounds.
        let client = PtyClient::spawn("cat", &[], Path::new("."), 0, 0, 100).expect("spawn");
        assert_eq!(client.grid_size(), Some((PTY_MIN_ROWS, PTY_MIN_COLS)));
        client
            .resize(u16::MAX, u16::MAX)
            .expect("resize to the maximum");
        assert_eq!(client.grid_size(), Some((PTY_MAX_ROWS, PTY_MAX_COLS)));
        client.resize(0, 0).expect("resize to nothing");
        assert_eq!(client.grid_size(), Some((PTY_MIN_ROWS, PTY_MIN_COLS)));
    }

    /// A shell that exits at once, reaped and with its reader finished. The
    /// reader thread has returned by then, so a test can set the client back to
    /// "no end of input yet" or hand it a reader that never ends, and stand in
    /// for a grandchild holding the PTY open on a platform where no grandchild
    /// can (macOS revokes the terminal when its session leader exits).
    fn reaped_and_drained_client() -> PtyClient {
        let args = vec!["-c".to_string(), "exit 0".to_string()];
        let mut client =
            PtyClient::spawn("/bin/sh", &args, Path::new("."), 5, 40, 100).expect("spawn pty");
        let deadline = Instant::now() + std::time::Duration::from_secs(5);
        while client.try_wait().is_none() || !client.is_exited() {
            assert!(Instant::now() < deadline, "the shell did not end in time");
            thread::sleep(std::time::Duration::from_millis(5));
        }
        if let Some(reader) = client.reader_thread.take() {
            reader.join().expect("the reader finished");
        }
        client
    }

    /// `a_reaped_child_is_not_live_even_while_its_pty_stays_open` with the
    /// open PTY stood in for, so it runs on every platform.
    #[test]
    fn a_reaped_child_is_not_live_while_its_reader_has_not_ended() {
        let client = reaped_and_drained_client();
        client.exited.store(false, Ordering::Release);
        assert!(!client.is_exited(), "no end of input, as the test set it");
        assert!(
            !client.is_live(),
            "a reaped child is not running, whatever is still holding the PTY open"
        );
    }

    /// `dropping_a_pty_never_waits_on_a_disowned_job_holding_it_open` with the
    /// job stood in for by a reader that does not end until the test says so,
    /// so it runs on every platform.
    #[test]
    fn dropping_a_pty_never_waits_on_a_reader_that_has_not_ended() {
        let mut client = reaped_and_drained_client();
        let (release, held) = std::sync::mpsc::channel::<()>();
        client.reader_thread = Some(thread::spawn(move || {
            let _ = held.recv();
        }));
        let (tx, rx) = std::sync::mpsc::channel();
        thread::spawn(move || {
            drop(client);
            let _ = tx.send(());
        });
        let dropped = rx.recv_timeout(Duration::from_secs(5));
        let _ = release.send(());
        assert!(
            dropped.is_ok(),
            "dropping the client must not wait on a reader that has not ended"
        );
    }

    // Linux only: macOS revokes a terminal when its session leader exits, so
    // no job can hold it open past the shell and the reader reaches end of
    // input with the reap. The predicate runs on macOS in
    // `a_reaped_child_is_not_live_while_its_reader_has_not_ended`.
    #[cfg(target_os = "linux")]
    #[test]
    fn a_reaped_child_is_not_live_even_while_its_pty_stays_open() {
        // The launch-over-live gate asks `is_live`, and asking `is_exited`
        // alone gets this case wrong: the shell exits and is reapable at once,
        // but the backgrounded `sleep` inherited the PTY, so the read side never
        // reaches end of input and `is_exited` stays false for as long as the
        // prune's drain grace lets the entry stand. Nothing is running in that
        // tab, and a refusal naming it would be about a process that is gone.
        //
        // The grandchild has to ignore SIGHUP to hold the slave open: the kernel
        // hangs the terminal up when the session leader exits, and a plain
        // `sleep` dies with it, which EOFs the read side and reproduces nothing.
        let args = vec![
            "-c".to_string(),
            "trap '' HUP; sleep 30 & exit 0".to_string(),
        ];
        let mut client =
            PtyClient::spawn("/bin/sh", &args, Path::new("."), 5, 40, 100).expect("spawn pty");
        assert!(client.is_live(), "the shell has not exited yet");

        let deadline = Instant::now() + std::time::Duration::from_secs(5);
        while client.try_wait().is_none() {
            assert!(Instant::now() < deadline, "the shell did not exit in time");
            thread::sleep(std::time::Duration::from_millis(5));
        }

        assert!(
            !client.is_exited(),
            "the backgrounded child holds the PTY open, so there is no end of \
             input to observe: without that this test would prove nothing"
        );
        assert!(
            !client.is_live(),
            "a reaped child is not running, whatever is still holding the PTY open"
        );
    }

    /// A client dropped while its child still runs runs the leader-exit hook
    /// before the leader is reaped. portable-pty's `child.kill()` REAPS the
    /// child through its own `try_wait`, so the hook must run before that
    /// kill, while a WNOWAIT wait can still find the child.
    #[test]
    fn a_dropped_clients_hook_runs_before_its_leader_is_reaped() {
        let dir = tempfile::tempdir().expect("tempdir");
        let args = vec!["-c".to_string(), "exec sleep 300".to_string()];
        let client = PtyClient::spawn("/bin/sh", &args, dir.path(), 5, 40, 100).expect("spawn pty");
        let pid = client.child_process_id().expect("a pid");
        let seen = std::sync::Arc::new(std::sync::Mutex::new(None::<bool>));
        let record = std::sync::Arc::clone(&seen);
        client.set_leader_exit_hook(Box::new(move || {
            // A child not yet reaped is still this process's to wait for; a
            // reaped one answers "no such child".
            let unreaped = rustix::process::Pid::from_raw(pid.cast_signed()).is_some_and(|pid| {
                !matches!(
                    rustix::process::waitid(
                        rustix::process::WaitId::Pid(pid),
                        rustix::process::WaitIdOptions::EXITED
                            | rustix::process::WaitIdOptions::NOHANG
                            | rustix::process::WaitIdOptions::NOWAIT,
                    ),
                    Err(rustix::io::Errno::CHILD)
                )
            });
            *record.lock().unwrap() = Some(unreaped);
        }));
        thread::sleep(std::time::Duration::from_millis(100));
        drop(client);
        let seen = *seen.lock().unwrap();
        assert_eq!(
            seen,
            Some(true),
            "the leader-exit hook ran after the leader {pid} was reaped (None: never ran)"
        );
    }

    /// Before the reap the child's group is always signalled; after it, only
    /// while a recorded member holds the group id.
    #[test]
    fn a_reaped_childs_group_is_signalled_only_while_a_recorded_member_holds_it() {
        let dir = tempfile::tempdir().expect("tempdir");
        let pidfile = dir.path().join("job.pid");
        let args = vec![
            "-c".to_string(),
            format!(
                "trap '' HUP; sleep 300 & echo $! > '{}'; exit 0",
                pidfile.display()
            ),
        ];
        let mut client =
            PtyClient::spawn("/bin/sh", &args, dir.path(), 5, 40, 100).expect("spawn pty");
        let group = client.child_process_id().expect("a pid");
        assert_eq!(
            client.signal_targets().child,
            Some(group),
            "before the reap"
        );
        let deadline = Instant::now() + std::time::Duration::from_secs(5);
        while client.try_wait().is_none() {
            assert!(Instant::now() < deadline, "the shell did not exit in time");
            thread::sleep(std::time::Duration::from_millis(5));
        }
        let job: u32 = std::fs::read_to_string(&pidfile)
            .expect("the job's pid")
            .trim()
            .parse()
            .expect("a pid");
        assert_eq!(
            client.signal_targets().child,
            None,
            "reaped, with nothing recorded: the group id is not signalled"
        );
        let recorded = crate::process_sessions::ProcessIdentity {
            pid: job,
            start_time: crate::process_sessions::process_start(job).expect("its start"),
            boot: crate::process_sessions::current_boot(),
        };
        client.set_recorded_members(Box::new(move || vec![recorded]));
        assert_eq!(
            client.signal_targets().child,
            Some(group),
            "a recorded member alive in the group holds its id"
        );
        if let Some(pid) = rustix::process::Pid::from_raw(job.cast_signed()) {
            let _ = rustix::process::kill_process(pid, rustix::process::Signal::KILL);
        }
        let deadline = Instant::now() + std::time::Duration::from_secs(5);
        while client.signal_targets().child.is_some() {
            assert!(Instant::now() < deadline, "the member never went");
            thread::sleep(std::time::Duration::from_millis(5));
        }
        drop(client);
    }

    /// A group the record refuses is not signalled through the foreground slot,
    /// even when the foreground slot names that same id.
    #[test]
    fn a_refused_group_is_not_signalled_through_the_foreground_slot() {
        let group = 4321;
        let refused = signal_group_targets(Some(group), GroupHold::Refused, Some(group));
        assert_eq!(
            refused.child, None,
            "nothing recorded holds the group id, so it is not signalled"
        );
        assert_eq!(
            refused.foreground, None,
            "the foreground slot names the same id, which the record refused"
        );
    }

    /// A job-controlled app in a group of its own is still signalled, whatever
    /// the record says about the child's group.
    #[test]
    fn a_different_foreground_group_is_still_signalled() {
        let targets = signal_group_targets(Some(4321), GroupHold::Refused, Some(8765));
        assert_eq!(targets.child, None);
        assert_eq!(
            targets.foreground,
            Some(8765),
            "the foreground group is a different one, so it is signalled"
        );
    }

    /// A group the record still holds is signalled in the child's slot, once.
    #[test]
    fn a_group_the_record_holds_is_signalled_in_the_childs_slot() {
        let group = 4321;
        let held = signal_group_targets(Some(group), GroupHold::Held, Some(group));
        assert_eq!(held.child, Some(group));
        assert_eq!(
            held.foreground, None,
            "the foreground slot repeats the group the child's slot already signals"
        );
    }

    /// The deferral decision: a record still in flight defers the group
    /// signal, a landed one decides it now, and a wait that timed out signals
    /// nothing whatever the group looks like.
    #[test]
    fn a_reaped_groups_signal_is_deferred_while_its_record_is_in_flight() {
        assert_eq!(reaped_group_plan(Recording::InFlight), GroupPlan::Deferred);
        assert_eq!(reaped_group_plan(Recording::Landed), GroupPlan::Now);
        assert!(
            deferred_group_kill(Recording::Landed, || true),
            "landed, held: signalled"
        );
        assert!(
            !deferred_group_kill(Recording::Landed, || false),
            "landed, nothing recorded holds it: not signalled"
        );
        let mut asked = false;
        assert!(
            !deferred_group_kill(Recording::InFlight, || {
                asked = true;
                true
            }),
            "timed out: nothing is signalled"
        );
        assert!(!asked, "and the group is not even looked at");
    }

    /// A child already reaped is never signalled again: its pid is free and
    /// may name an unrelated process by the time the client drops.
    #[test]
    fn a_reaped_child_is_never_signalled_again() {
        let args = vec!["-c".to_string(), "exit 0".to_string()];
        let mut client =
            PtyClient::spawn("/bin/sh", &args, Path::new("."), 5, 40, 100).expect("spawn pty");
        let pid = client.child_process_id().expect("a pid");
        assert_eq!(
            client
                .child_to_signal()
                .map(rustix::process::Pid::as_raw_pid),
            Some(pid.cast_signed()),
            "an unreaped child is signalled at its pid"
        );
        let deadline = Instant::now() + std::time::Duration::from_secs(5);
        while client.try_wait().is_none() {
            assert!(Instant::now() < deadline, "the shell did not exit in time");
            thread::sleep(std::time::Duration::from_millis(5));
        }
        assert_eq!(
            client.child_to_signal(),
            None,
            "once reaped, its pid is never signalled"
        );
        drop(client);
    }

    /// A child that exits on its own has what it left running in its session
    /// recorded as soon as it is seen to exit, before it is reaped, not only
    /// when the client drops: in between, the session number proves nothing
    /// and a removal must still find the job.
    #[test]
    fn a_child_seen_to_exit_has_its_survivors_recorded_before_the_client_drops() {
        struct Kill(std::path::PathBuf);
        impl Drop for Kill {
            fn drop(&mut self) {
                if let Ok(text) = std::fs::read_to_string(&self.0)
                    && let Some(pid) = text
                        .trim()
                        .parse::<i32>()
                        .ok()
                        .and_then(rustix::process::Pid::from_raw)
                {
                    let _ = rustix::process::kill_process(pid, rustix::process::Signal::KILL);
                }
            }
        }

        let dir = tempfile::tempdir().expect("tempdir");
        let pidfile = dir.path().join("job.pid");
        let args = vec![
            "-c".to_string(),
            format!(
                "trap '' HUP; sleep 300 & echo $! > '{}'; exit 0",
                pidfile.display()
            ),
        ];
        let mut client =
            PtyClient::spawn("/bin/sh", &args, dir.path(), 5, 40, 100).expect("spawn pty");
        let session = client.process_session().expect("a session");
        let registry = crate::process_sessions::AgentProcessRegistry::default();
        client.set_leader_exit_hook(registry.leader_exit_hook(session));
        let _job = Kill(pidfile.clone());

        let deadline = Instant::now() + std::time::Duration::from_secs(5);
        while client.try_wait().is_none() {
            assert!(Instant::now() < deadline, "the shell did not exit in time");
            thread::sleep(std::time::Duration::from_millis(5));
        }
        registry.wait_for_all_recordings(std::time::Duration::from_secs(5));

        let job: u32 = std::fs::read_to_string(&pidfile)
            .expect("the job's pid")
            .trim()
            .parse()
            .expect("a pid");
        assert!(
            registry
                .survivors_of(&[session])
                .iter()
                .any(|identity| identity.pid == job),
            "the job the shell left running is recorded while the client still stands"
        );
        drop(client);
    }

    /// Before dux reaps a child that exited, it records what that child left
    /// running. `try_wait` fires the leader-exit hook and then reaps, and the
    /// hook's record runs on a thread of its own, so a look that runs straight
    /// after the reap (a pull or switch's move check, an editor or
    /// changes-pane delete, which all ask `cwd_occupant`) finds the leader gone
    /// and must still see the job the shell left working in the folder.
    #[test]
    fn a_look_right_after_the_reap_sees_the_job_the_leader_left() {
        let mut misses = 0;
        let attempts = 10;
        for _ in 0..attempts {
            let dir = tempfile::tempdir().expect("tempdir");
            std::fs::create_dir_all(dir.path().join("build")).expect("build");
            let pidfile = dir.path().join("job.pid");
            let args = vec![
                "-c".to_string(),
                format!(
                    "trap '' HUP; (cd build && exec sleep 300) & echo $! > '{}'; exit 0",
                    pidfile.display()
                ),
            ];
            let mut client =
                PtyClient::spawn("/bin/sh", &args, dir.path(), 5, 40, 100).expect("spawn pty");
            let session = client.process_session().expect("a session");
            let registry = crate::process_sessions::AgentProcessRegistry::default();
            registry.register("a1", session, dir.path());
            client.set_leader_exit_hook(registry.leader_exit_hook(session));
            let deadline = Instant::now() + std::time::Duration::from_secs(5);
            while !pidfile.exists() {
                assert!(Instant::now() < deadline, "the job never started");
                thread::sleep(std::time::Duration::from_millis(5));
            }
            while client.try_wait().is_none() {
                assert!(Instant::now() < deadline, "the shell did not exit in time");
                thread::sleep(std::time::Duration::from_millis(1));
            }
            // The leader is reaped now. A pull's or a delete's look at the
            // folder the job works in:
            let seen = registry.cwd_occupant(&dir.path().join("build"), &[]);
            registry.wait_for_all_recordings(std::time::Duration::from_secs(5));
            // Control: once the record has landed, the same look sees the job.
            let seen_after = registry.cwd_occupant(&dir.path().join("build"), &[]);
            let job = std::fs::read_to_string(&pidfile)
                .ok()
                .and_then(|text| text.trim().parse::<i32>().ok())
                .and_then(rustix::process::Pid::from_raw);
            if let Some(job) = job {
                let _ = rustix::process::kill_process(job, rustix::process::Signal::KILL);
            }
            drop(client);
            assert!(seen_after.is_some(), "control: the recorded job is seen");
            if seen.is_none() {
                misses += 1;
            }
        }
        assert_eq!(
            misses, 0,
            "in {misses} of {attempts} runs a look right after the leader was reaped found \
             nothing working in the job's folder: the record lands after the reap"
        );
    }

    #[test]
    fn reaped_at_is_none_while_the_child_is_alive() {
        // `reaped_at` is the clock the prune's drain grace runs off, so it must
        // stay unset until a `try_wait` actually observes an exit.
        let mut client = PtyClient::spawn("cat", &[], Path::new("."), 5, 40, 100).expect("spawn");
        assert_eq!(client.reaped_at(), None, "never polled: no reap yet");
        assert!(client.try_wait().is_none(), "cat is still running");
        assert_eq!(
            client.reaped_at(),
            None,
            "a poll that found no exit must not stamp a reap instant"
        );
    }

    /// The subscriber count is what the terminal UI's "N remote" indicator is
    /// made of, so it has to follow a viewer arriving and leaving, and a viewer
    /// leaves when its guard drops rather than at the next byte of output.
    #[test]
    fn the_subscriber_count_follows_a_viewer_arriving_and_leaving() {
        let client = PtyClient::spawn("cat", &[], Path::new("."), 5, 40, 100).expect("spawn pty");
        assert_eq!(
            client.subscriber_count(),
            0,
            "the terminal UI reads the grid and never subscribes, so an unwatched pty is zero"
        );

        let (guard, _rx) = client.subscribe();
        assert_eq!(client.subscriber_count(), 1, "one browser is watching");
        let (guard2, _rx2) = client.subscribe();
        assert_eq!(client.subscriber_count(), 2);

        drop(guard2);
        assert_eq!(
            client.subscriber_count(),
            1,
            "a viewer leaves when its guard drops, not at the next byte of output"
        );
        drop(guard);
        assert_eq!(client.subscriber_count(), 0);
    }

    #[test]
    fn subscribe_racing_the_exit_disconnect_never_registers_after_it() {
        // The reader marks the PTY exited and then clears the subscriber list
        // once, under its lock. A subscribe that read "not exited" before that
        // and registered after it would never be disconnected. The helper holds
        // the lock while the subscribe is under way and publishes the exit
        // inside it, exactly as the reader does.
        let client = PtyClient::spawn("cat", &[], Path::new("."), 5, 40, 100).expect("spawn");
        let subscribers = Arc::clone(&client.subscribers);
        let exited = Arc::clone(&client.exited);
        let (locked_tx, locked_rx) = std::sync::mpsc::channel();
        let helper = thread::spawn(move || {
            let mut subs = subscribers.lock().expect("subscribers mutex poisoned");
            locked_tx.send(()).expect("test thread alive");
            thread::sleep(std::time::Duration::from_millis(100));
            exited.store(true, Ordering::Release);
            subs.clear();
        });
        locked_rx.recv().expect("helper took the lock");
        let (_guard, rx) = client.subscribe();
        helper.join().expect("helper thread panicked");
        assert_eq!(
            client.subscriber_count(),
            0,
            "a subscriber registered after the one-shot disconnect is never disconnected"
        );
        assert!(matches!(
            rx.try_recv(),
            Err(std::sync::mpsc::TryRecvError::Disconnected)
        ));
    }

    #[test]
    fn subscribe_after_exit_does_not_leak_a_dead_subscriber() {
        // `subscribe` checks `is_exited()` (monotonic, set once by the reader
        // thread) before registering, so a subscribe landing after the reader
        // thread's one-shot `subs.clear()` on EOF never joins a subscriber list
        // that will never clear again, and its receiver observes `Disconnected`
        // immediately instead of only ever seeing `Timeout`.
        let args = vec!["-c".to_string(), "exit 0".to_string()];
        let client =
            PtyClient::spawn("/bin/sh", &args, Path::new("."), 5, 40, 100).expect("spawn pty");

        // Wait for the reader thread to observe EOF and set `exited`.
        let deadline = Instant::now() + std::time::Duration::from_secs(3);
        while !client.is_exited() {
            assert!(Instant::now() < deadline, "child did not exit in time");
            thread::sleep(std::time::Duration::from_millis(5));
        }
        // Give the reader thread a moment to also finish its post-loop
        // `subs.clear()` so this genuinely exercises the post-clear window,
        // not just a race with it.
        thread::sleep(std::time::Duration::from_millis(50));

        let (_guard, rx) = client.subscribe();

        // The subscriber must never have been registered: the shared list
        // stays empty (nothing for a later prune to find or leak).
        assert!(
            client
                .subscribers
                .lock()
                .expect("subscribers mutex poisoned")
                .is_empty(),
            "a post-exit subscribe must not be added to the subscriber list"
        );
        // The receiver must observe disconnection immediately (its sender was
        // never stored), not block waiting for a `subs.clear()` that will
        // never come again.
        match rx.recv_timeout(std::time::Duration::from_millis(200)) {
            Err(std::sync::mpsc::RecvTimeoutError::Disconnected) => {}
            other => panic!(
                "expected an immediately-disconnected receiver for a post-exit \
                 subscribe, got {other:?}"
            ),
        }
    }

    // ---------------------------------------------------------------------
    // Replay handoff: a freshly connected client must see every byte of the
    // child's output EXACTLY ONCE, in order, with nothing lost.
    //
    // The failure these pin is not cosmetic. `subscribe_with_repaint` hands a
    // client a snapshot of the grid plus a live byte stream, and if a chunk can
    // land in BOTH the client renders the snapshot's tail and then a replay of
    // bytes already inside it: for line-oriented output that appends, so the log
    // reads as a jump forward followed by a jump back. If a chunk can land in
    // NEITHER, the agent's output is silently lost, which is worse.
    // ---------------------------------------------------------------------

    /// Width of the numeric part of the `L<n>` marker lines these tests stream.
    ///
    /// It is FIXED, and that is load bearing. A PTY read can cut a line anywhere,
    /// so the grid routinely ends mid-number and the next chunk carries the rest;
    /// the checks below therefore join the repaint and the live stream before
    /// parsing, and the join is what puts such a number back together. With
    /// variable-width ids a join of two halves that do NOT belong together also
    /// yields a well-formed number, so a stream that had genuinely lost bytes was
    /// reported with a FABRICATED id (measured: a repaint ending `L5` and a chunk
    /// opening `4465` were reported as one line `L54465`, which describes no line
    /// either side ever produced). With a fixed width the arithmetic gives it
    /// away: the repaint keeps the first `k` digits of the line it was cut in and
    /// the chunk carries the last `width - m` digits of the line IT was cut in, so
    /// the join is `width` digits long only when `k == m`, which is exactly the
    /// case where the two halves are the same line. Every other join comes out the
    /// wrong length and [`scan_line_ids`] names it as itself instead of printing a
    /// number nobody can act on. (A loss that happens to cut both lines at the
    /// same digit still yields a well-formed id, but it is then a real id from the
    /// halves that were joined, and it is off by more than one, so the ordinary
    /// contiguity check still reports it.)
    const LINE_ID_DIGITS: usize = 8;

    /// A shell that emits one `L<n>` line per line we write to it, so a test
    /// decides exactly when output is produced and never sleeps on a guess.
    /// `stty -echo` keeps the line discipline from echoing our own writes back,
    /// so the child's output is only the lines it prints.
    const LINE_ECHOER: &str =
        "stty -echo; while IFS= read -r n; do printf 'L%08d\\r\\n' \"$n\"; done";

    fn spawn_line_echoer(scrollback: usize) -> PtyClient {
        let args = vec!["-c".to_string(), LINE_ECHOER.to_string()];
        PtyClient::spawn("/bin/sh", &args, Path::new("."), 6, 40, scrollback).expect("spawn pty")
    }

    /// [`LINE_ECHOER`] with each line padded out to about 4 KiB by a long run of
    /// no-op SGR resets. The padding is what lets a test push megabytes of child
    /// output through the reader without paying for megabytes of grid: `ESC[0m`
    /// advances the parser and occupies the byte stream but writes no cell, so
    /// 1500 echoed lines are 6 MB on the wire and still only 1500 rows of
    /// history. Measured with `/bin/sh`: 4107 bytes per echoed line.
    const PADDED_LINE_ECHOER: &str = "stty -echo; pad=$(printf '\\033[0m'); i=0; \
         while [ $i -lt 10 ]; do pad=\"$pad$pad\"; i=$((i+1)); done; \
         while IFS= read -r n; do printf 'L%08d%s\\r\\n' \"$n\" \"$pad\"; done";

    fn spawn_padded_line_echoer(scrollback: usize) -> PtyClient {
        let args = vec!["-c".to_string(), PADDED_LINE_ECHOER.to_string()];
        PtyClient::spawn("/bin/sh", &args, Path::new("."), 6, 40, scrollback).expect("spawn pty")
    }

    /// Every row the grid holds, scrollback history first and then the viewport,
    /// right-trimmed. The snapshot only ever exposes the visible rows, so a test
    /// that needs to prove nothing fell out of history has to read the grid.
    fn all_grid_lines(client: &PtyClient) -> Vec<String> {
        let terminal = client.terminal.lock().expect("terminal mutex poisoned");
        let history = crate::numeric::grid_i32(terminal.term.grid().history_size());
        let rows = i32::from(terminal.rows);
        let cols = usize::from(terminal.cols);
        let mut out = Vec::with_capacity(
            usize::try_from(history + rows).expect("a grid has no negative size"),
        );
        for line in -history..rows {
            let row = &terminal.term.grid()[Line(line)];
            let mut text = String::with_capacity(cols);
            for c in 0..cols {
                text.push(row[Column(c)].c);
            }
            out.push(text.trim_end().to_string());
        }
        out
    }

    /// The `L<n>` ids carried by `lines`, in order.
    fn grid_line_ids(lines: &[String]) -> Vec<u64> {
        lines
            .iter()
            .filter_map(|line| {
                let rest = line.strip_prefix('L')?;
                let digits: String = rest.chars().take_while(char::is_ascii_digit).collect();
                (digits.len() == LINE_ID_DIGITS).then(|| digits.parse().ok())?
            })
            .collect()
    }

    /// Drop ANSI escape sequences so the remaining bytes are the text a client
    /// would end up displaying.
    fn strip_ansi(bytes: &[u8]) -> Vec<u8> {
        let mut out = Vec::with_capacity(bytes.len());
        let mut i = 0usize;
        while i < bytes.len() {
            if bytes[i] == 0x1b && i + 1 < bytes.len() {
                match bytes[i + 1] {
                    // CSI: parameters then a final byte in 0x40..=0x7e.
                    b'[' => {
                        let mut j = i + 2;
                        while j < bytes.len() && !(0x40..=0x7e).contains(&bytes[j]) {
                            j += 1;
                        }
                        i = j.saturating_add(1);
                    }
                    // OSC: terminated by BEL or ST.
                    b']' => {
                        let mut j = i + 2;
                        while j < bytes.len() && bytes[j] != 0x07 {
                            if bytes[j] == 0x1b && j + 1 < bytes.len() && bytes[j + 1] == b'\\' {
                                j += 1;
                                break;
                            }
                            j += 1;
                        }
                        i = j.saturating_add(1);
                    }
                    _ => i += 2,
                }
                continue;
            }
            out.push(bytes[i]);
            i += 1;
        }
        out
    }

    /// What a scan of a byte stream for `L<n>` markers found.
    struct LineIdScan {
        /// Every complete id, in the order it appears.
        ids: Vec<u64>,
        /// Digit runs whose length was not [`LINE_ID_DIGITS`], as
        /// `(byte offset, the run)`. A run that is too SHORT at the very END of
        /// the stream is simply a chunk cut in half and is not recorded. Every
        /// other wrong-length run is, including one that is too LONG at the end
        /// (a run cut short cannot have grown past the width) and a bare marker
        /// letter with no digits behind it at a junction: those mean the two
        /// halves that were joined did not belong together, which is bytes lost
        /// or bytes replayed.
        malformed: Vec<(usize, String)>,
    }

    /// Scan `bytes` for `L<n>` markers. Callers pass the repaint and the live
    /// stream CONCATENATED, so a line split across the junction (the grid ends
    /// mid-number and the stream carries the rest) reads back as the one id it
    /// really is.
    fn scan_line_ids(bytes: &[u8]) -> LineIdScan {
        let text = String::from_utf8_lossy(&strip_ansi(bytes)).to_string();
        let raw = text.as_bytes();
        let mut scan = LineIdScan {
            ids: Vec::new(),
            malformed: Vec::new(),
        };
        let mut i = 0usize;
        while i < raw.len() {
            if raw[i] == b'L' {
                let mut j = i + 1;
                while j < raw.len() && raw[j].is_ascii_digit() {
                    j += 1;
                }
                let run = &text[i + 1..j];
                // A run is only excusable as a chunk boundary when it could
                // still have been GROWING when the stream stopped: too few
                // digits, and nothing after it. A run that is already too LONG
                // cannot have been cut short, and a marker with no digits at all
                // is not a partial number as long as some other byte follows it,
                // so both are faults wherever they sit.
                let at_end_of_stream = j >= raw.len();
                let excusable_boundary = at_end_of_stream && run.len() < LINE_ID_DIGITS;
                if run.len() == LINE_ID_DIGITS {
                    scan.ids.push(run.parse::<u64>().expect("digits"));
                } else if !excusable_boundary {
                    scan.malformed.push((i, run.to_string()));
                }
                if j > i + 1 {
                    i = j;
                    continue;
                }
            }
            i += 1;
        }
        scan
    }

    /// Every complete `L<n>` id in `bytes`, in the order it appears.
    fn line_ids(bytes: &[u8]) -> Vec<u64> {
        scan_line_ids(bytes).ids
    }

    /// Poll `cond` until it holds, returning whether it ever did.
    fn wait_until(timeout: std::time::Duration, mut cond: impl FnMut() -> bool) -> bool {
        let deadline = Instant::now() + timeout;
        loop {
            if cond() {
                return true;
            }
            if Instant::now() >= deadline {
                return false;
            }
            thread::sleep(std::time::Duration::from_millis(2));
        }
    }

    /// Drain everything currently queued on a subscriber's receiver.
    fn drain(rx: &std::sync::mpsc::Receiver<Vec<u8>>, settle: std::time::Duration) -> Vec<u8> {
        let mut out = Vec::new();
        while let Ok(chunk) = rx.recv_timeout(settle) {
            out.extend_from_slice(&chunk);
        }
        out
    }

    #[test]
    fn scan_line_ids_names_a_join_of_two_different_lines_instead_of_inventing_one() {
        // The exact shape the busy-PTY check parses: a repaint whose grid ends
        // mid-number, immediately followed by the live chunk carrying the rest.
        let repaint_tail = b"L00000454\r\nL00000455\r\nL0000";

        // The halves belong together, so the join is the line they came from.
        let ok = scan_line_ids(&[repaint_tail.as_slice(), b"0456\r\n"].concat());
        assert_eq!(ok.ids, vec![454, 455, 456]);
        assert_eq!(ok.malformed, Vec::<(usize, String)>::new());

        // They do not, because bytes went missing between them. Under a
        // variable-width format this join reads as a perfectly well-formed line
        // that neither side ever printed; the fixed width makes it the wrong
        // length, so it is reported as what it is.
        let lost = scan_line_ids(&[repaint_tail.as_slice(), b"04465\r\n"].concat());
        assert_eq!(lost.ids, vec![454, 455]);
        assert_eq!(
            lost.malformed,
            vec![(22usize, "000004465".to_string())],
            "a wrong-width marker must be reported as itself, not turned into an id"
        );

        // A run cut short by the END of the stream is just a chunk boundary and
        // is not a fault.
        let cut = scan_line_ids(b"L00000454\r\nL0000");
        assert_eq!(cut.ids, vec![454]);
        assert_eq!(cut.malformed, Vec::<(usize, String)>::new());

        // A run LONGER than the fixed width is never a chunk cut short, so it is
        // a fault wherever it sits, end of stream included.
        let too_long = scan_line_ids(b"L00000454\r\nL0000045566");
        assert_eq!(too_long.ids, vec![454]);
        assert_eq!(
            too_long.malformed,
            vec![(11usize, "0000045566".to_string())],
            "an over-length run cannot be a chunk cut short",
        );

        // A bare marker letter with no digits after it is likewise not a partial
        // number, so long as there is a following byte to prove the stream did
        // not simply stop on the letter.
        let bare = scan_line_ids(b"L00000454\r\nL\r\n");
        assert_eq!(bare.ids, vec![454]);
        assert_eq!(
            bare.malformed,
            vec![(11usize, String::new())],
            "a marker with no digits at a junction is a fault, not a boundary",
        );

        // A stream that ends ON the marker letter really could be a chunk cut in
        // half, so it stays unrecorded.
        let trailing = scan_line_ids(b"L00000454\r\nL");
        assert_eq!(trailing.ids, vec![454]);
        assert_eq!(trailing.malformed, Vec::<(usize, String)>::new());
    }

    #[test]
    fn a_client_does_not_join_the_fan_out_list_before_it_can_reach_its_snapshot() {
        // The SUBSCRIBE half of the exactly-once handoff, guarded by the one
        // thing about it that is directly observable: a client must not appear in
        // the fan-out list while it is still blocked from taking its snapshot.
        //
        // Be honest about the gap between the name and the contract. The contract
        // (see `subscribe_with_repaint`) is that registration and the snapshot
        // happen under ONE hold of the terminal lock. This test does not pin
        // that, and cannot cheaply: an implementation that took the lock,
        // registered, released it, then re-took it to snapshot would satisfy
        // every assertion below and still have the original bug. What it does
        // pin, deterministically, is that registration is behind the terminal
        // lock at all, which is the half that was actually missing. It
        // constructs no duplicated byte and observes none.
        //
        // Registering first and snapshotting second, with the lock taken only for
        // the snapshot, opens a window in which a chunk is fanned out to a client
        // that is still parked waiting for its grid. That chunk then lands in the
        // channel AND in the snapshot the client is about to be handed, so the
        // client renders the snapshot's tail and then a replay of bytes already
        // inside it. `Mutex` is not fair, so the window is not "a few bytes": the
        // reader barges and the overlap is bounded only by how long the client is
        // starved (measured at thousands of lines on a busy PTY).
        //
        // The window is CONSTRUCTED rather than raced for. A helper thread holds
        // the terminal lock, so a `subscribe_with_repaint` on this thread cannot
        // reach its snapshot, and the helper then watches the subscriber list. If
        // the call registered anyway, the window exists. It must not.
        //
        // `PtyClient` is not `Sync`, so the orchestration runs on the helper with
        // only the shared handles while THIS thread makes the real call.
        let client = spawn_line_echoer(500);
        client.write_bytes(b"1\r").expect("write");
        wait_for_viewport(&client, "L00000001");

        let terminal = Arc::clone(&client.terminal);
        let subscribers = Arc::clone(&client.subscribers);
        let (holding_tx, holding_rx) = std::sync::mpsc::channel::<()>();

        let helper = thread::spawn(move || {
            let held = terminal.lock().expect("terminal mutex poisoned");
            // Only now may the subscriber try to snapshot, so it is guaranteed to
            // park on this lock rather than sail through.
            holding_tx.send(()).expect("main thread alive");
            // A one-sided wait: it can only give a client that registers early
            // more time to have done so, and a client that cannot register until
            // it holds this lock cannot register at all while the helper holds it,
            // however long the wait runs.
            let registered = wait_until(std::time::Duration::from_millis(300), || {
                !subscribers
                    .lock()
                    .expect("subscribers mutex poisoned")
                    .is_empty()
            });
            drop(held);
            registered
        });

        holding_rx.recv().expect("helper thread alive");
        let (_guard, repaint, rx) = client.subscribe_with_repaint();
        let registered_while_parked = helper.join().expect("helper thread");

        assert!(
            !registered_while_parked,
            "a client appeared in the fan-out list while it was still parked \
             waiting for the grid it is about to be handed; every chunk read in \
             that window would reach the client twice"
        );

        // And the ordinary invariant the client cares about, end to end.
        for n in 2..=6 {
            client
                .write_bytes(format!("{n}\r").as_bytes())
                .expect("write");
        }
        wait_for_viewport(&client, "L00000006");

        let mut combined = strip_ansi(&repaint);
        combined.extend_from_slice(&drain(&rx, std::time::Duration::from_millis(200)));
        assert_eq!(
            line_ids(&combined),
            vec![1, 2, 3, 4, 5, 6],
            "a freshly connected client must see each line exactly once and in \
             order (its whole byte stream reads {:?})",
            String::from_utf8_lossy(&combined),
        );
    }

    /// A line echoer that also rings the terminal bell on every line it prints.
    ///
    /// The bell is an ANCHOR, not decoration. The reader loop scans every chunk
    /// for attention signals BEFORE it takes the terminal lock and before it fans
    /// anything out, in either arrangement of those two steps, so a raised bell
    /// proves the reader is already holding that chunk. Without it a test that
    /// asserts "the reader has not fanned this out yet" cannot tell a correctly
    /// parked reader from one that simply has not read the bytes yet.
    const BELLING_LINE_ECHOER: &str =
        "stty -echo; while IFS= read -r n; do printf '\\aL%08d\\r\\n' \"$n\"; done";

    #[test]
    fn a_chunk_the_reader_already_holds_still_reaches_a_client_that_registers_first() {
        // The READER half of the exactly-once handoff, on its own and without
        // racing for it. The fan-out has to happen UNDER the terminal lock; with
        // it outside, this ordering loses a chunk outright:
        //
        //   reader:     fans chunk C out; nobody is subscribed, so C goes nowhere
        //   subscriber: takes the terminal lock, registers, snapshots a grid
        //               that does not contain C yet
        //   reader:     finally gets the lock and parses C
        //
        // C is in neither the repaint nor the channel and the client never sees
        // it, which is the missing-lines half of the reported corruption. Taking
        // the lock first makes the ordering impossible: a reader parked on the
        // lock has fanned nothing out, so a subscriber that registers while it is
        // parked is guaranteed to be sent the chunk when the lock is released.
        //
        // The window is CONSTRUCTED. This thread holds the terminal lock and then
        // performs, by hand, exactly the two steps `subscribe_with_repaint` takes
        // once it owns that lock (register, then snapshot). It cannot call the
        // real method, which would deadlock on the lock it is already holding.
        //
        // One acknowledged hole in the revert detection: it assumes the child's
        // single small write arrives at the reader as ONE read, so that a
        // fan-out placed before the lock would have carried the whole line
        // before this thread subscribes. A short read splitting that line would
        // let a reverted implementation still deliver the tail and pass. In
        // practice a write this small is never split, so this is recorded rather
        // than defended against.
        let args = vec!["-c".to_string(), BELLING_LINE_ECHOER.to_string()];
        let client =
            PtyClient::spawn("/bin/sh", &args, Path::new("."), 6, 40, 500).expect("spawn pty");
        client.write_bytes(b"1\r").expect("write");
        wait_for_viewport(&client, "L00000001");

        client.attention_bell.store(false, Ordering::Release);
        let held = client.terminal.lock().expect("terminal mutex poisoned");
        client.write_bytes(b"2\r").expect("write");
        assert!(
            wait_until(std::time::Duration::from_secs(5), || client
                .attention_bell
                .load(Ordering::Acquire)),
            "the reader never read the chunk carrying the second line"
        );
        // Give a fan-out placed BEFORE the lock every chance to have happened.
        // The wait is one-sided: it can only make an early fan-out more likely to
        // have completed, and a reader parked on the terminal lock cannot make
        // progress no matter how long it lasts, so it cannot turn a correct
        // reader into a failure.
        thread::sleep(std::time::Duration::from_millis(250));

        let (_guard, rx) = client.subscribe();
        let repaint = held.reconnect_repaint();
        drop(held);

        let mut combined = strip_ansi(&repaint);
        combined.extend_from_slice(&drain(&rx, std::time::Duration::from_millis(300)));
        assert_eq!(
            line_ids(&combined),
            vec![1, 2],
            "a chunk the reader was already holding must still reach a client \
             that registered before the chunk was parsed (its whole byte stream \
             reads {:?})",
            String::from_utf8_lossy(&combined),
        );
    }

    #[test]
    fn a_client_connecting_while_the_operator_reads_history_still_gets_every_line() {
        // A browser attaching is rebuilt from the GRID. While the reader held
        // bytes back, the grid a scrolled-back operator was looking at was stale
        // by however much the child had produced since, so a reconnect landing in
        // that window rebuilt from old content and the missing bytes had to be
        // stapled onto the repaint as a raw tail. Parsing unconditionally means
        // the grid is always current, so the repaint alone is exact and the
        // stapling is gone. Prove the property that mattered: connect mid
        // scrollback and lose nothing.
        let client = spawn_line_echoer(500);

        for n in 1..=8 {
            client
                .write_bytes(format!("{n}\r").as_bytes())
                .expect("write");
        }
        wait_for_viewport(&client, "L00000008");

        client.set_scrollback(3);
        assert_eq!(
            client.scrollback_offset(),
            3,
            "the operator is reading back"
        );

        for n in 9..=12 {
            client
                .write_bytes(format!("{n}\r").as_bytes())
                .expect("write");
        }
        assert!(
            wait_until(std::time::Duration::from_secs(5), || {
                grid_line_ids(&all_grid_lines(&client)).last() == Some(&12)
            }),
            "output produced while scrolled back must still reach the grid"
        );

        let (_guard, repaint, rx) = client.subscribe_with_repaint();
        client.write_bytes(b"13\r").expect("write");
        assert!(
            wait_until(std::time::Duration::from_secs(5), || {
                grid_line_ids(&all_grid_lines(&client)).last() == Some(&13)
            }),
            "the child never echoed the last line"
        );

        let mut combined = strip_ansi(&repaint);
        combined.extend_from_slice(&drain(&rx, std::time::Duration::from_millis(200)));
        assert_eq!(
            line_ids(&combined),
            (1..=13).collect::<Vec<u64>>(),
            "a client connecting while the operator reads history must be handed \
             every line exactly once (its whole byte stream reads {:?})",
            String::from_utf8_lossy(&combined),
        );
    }

    #[test]
    fn scrolling_back_never_drops_the_output_that_arrives_while_you_read() {
        // The whole point of parsing unconditionally. Reading history is a VIEW
        // operation: it must not change what the terminal records. dux used to
        // stop feeding the parser while the operator was scrolled back and hold
        // the child's bytes in a side buffer capped at 4 MiB, dropping the OLDEST
        // bytes on overflow, so a scrollback session across a busy build simply
        // lost the middle of it, permanently and silently. No real terminal does
        // this: tmux's pane reader parses regardless of copy mode, and alacritty
        // compensates the view rather than the stream.
        //
        // So: scroll back, produce well past that old cap, come back to the
        // bottom, and require every line to be in history, in order, with no gap.
        const LINES: u64 = 1500; // about 6.2 MB of child output, comfortably past 4 MiB.
        let client = spawn_padded_line_echoer(5000);

        // A subscriber sees the raw byte stream regardless of what the grid is
        // doing, which is how this test knows the child has finished echoing
        // without asking the grid a question it may refuse to answer.
        let (_guard, rx) = client.subscribe();

        client.write_bytes(b"1\r").expect("write the first line");
        wait_for_viewport(&client, "L00000001");

        // Build a little history, then scroll into it.
        for n in 2..=10 {
            client
                .write_bytes(format!("{n}\r").as_bytes())
                .expect("write");
        }
        wait_for_viewport(&client, "L00000010");
        client.set_scrollback(4);
        assert_eq!(
            client.scrollback_offset(),
            4,
            "the test has to actually be scrolled back to mean anything"
        );

        let mut input = String::new();
        for n in 11..=LINES {
            let _ = write!(input, "{n}\r");
        }
        client
            .write_bytes(input.as_bytes())
            .expect("write the bulk lines");

        // Wait for the last line on the wire, carrying a few bytes between chunks
        // so a marker split across a chunk boundary is still found.
        let marker = format!("L{LINES:08}");
        let deadline = Instant::now() + std::time::Duration::from_secs(120);
        let mut carry = String::new();
        loop {
            match rx.recv_timeout(std::time::Duration::from_millis(200)) {
                Ok(chunk) => {
                    carry.push_str(&String::from_utf8_lossy(&chunk));
                    if carry.contains(&marker) {
                        break;
                    }
                    let keep = carry.len().saturating_sub(marker.len());
                    carry.drain(..keep);
                }
                Err(std::sync::mpsc::RecvTimeoutError::Disconnected) => {
                    panic!("the echoer died before it echoed {marker}")
                }
                Err(std::sync::mpsc::RecvTimeoutError::Timeout) => {}
            }
            assert!(
                Instant::now() < deadline,
                "the echoer never reached {marker} on the wire"
            );
        }

        // Back to the live bottom, and give the grid a moment to hold every line.
        client.set_scrollback(0);
        assert!(
            wait_until(std::time::Duration::from_secs(30), || {
                grid_line_ids(&all_grid_lines(&client)).last() == Some(&LINES)
            }),
            "the last echoed line never reached the grid"
        );

        let ids = grid_line_ids(&all_grid_lines(&client));
        let expected: Vec<u64> = (1..=LINES).collect();
        if ids != expected {
            let missing: Vec<u64> = expected
                .iter()
                .copied()
                .filter(|n| !ids.contains(n))
                .collect();
            panic!(
                "scrolling back lost child output: the grid holds {} of {LINES} lines, \
                 first {:?}, last {:?}, {} missing (first few: {:?}). Reading history \
                 must never change what the terminal records.",
                ids.len(),
                ids.first(),
                ids.last(),
                missing.len(),
                missing.iter().take(5).collect::<Vec<_>>(),
            );
        }
    }

    #[test]
    fn many_clients_attaching_to_a_busy_pty_each_get_a_seamless_stream() {
        // A real, continuously streaming, line-oriented PTY with clients
        // attaching while it runs. For every attach, the repaint and the first
        // live chunk must join seamlessly, with no id repeated and none skipped.
        //
        // This is the SYSTEM-level check and it is inherently sampled, so the
        // two halves of the guarantee each also carry a constructed,
        // deterministic test of their own
        // (`a_client_does_not_join_the_fan_out_list_before_it_can_reach_its_snapshot`
        // for the subscribe side, which pins that registration happens behind the
        // terminal lock rather than the no-duplicate outcome itself, and
        // `a_chunk_the_reader_already_holds_still_reaches_a_client_that_registers_first`
        // for the reader side). Do not rely on this one to catch a revert.
        //
        // Enough lines that the child cannot possibly finish before the checks
        // below do, even on a loaded machine; the loop leaves as soon as it has
        // seen enough attaches and dropping the client kills the child.
        let total = 400_000u64;
        let script = format!(
            "i=1; while [ $i -le {total} ]; do printf 'L%08d\\n' \"$i\"; i=$((i+1)); done; echo END"
        );
        let args = vec!["-c".to_string(), script];
        let client =
            PtyClient::spawn("/bin/sh", &args, Path::new("."), 6, 40, 500_000).expect("spawn pty");
        assert!(
            wait_until(std::time::Duration::from_secs(10), || client.has_output()),
            "the child never produced any output"
        );

        let wanted = 25usize;
        let mut attaches = 0usize;
        let mut checked = 0usize;
        let deadline = Instant::now() + std::time::Duration::from_secs(30);
        while checked < wanted && Instant::now() < deadline {
            attaches += 1;
            let (guard, repaint, rx) = client.subscribe_with_repaint();
            if line_ids(&repaint).is_empty() {
                drop(guard);
                continue;
            }
            // The next live chunk, if the child is still running.
            let Ok(chunk) = rx.recv_timeout(std::time::Duration::from_millis(500)) else {
                drop(guard);
                break;
            };
            drop(guard);

            let mut joined = strip_ansi(&repaint);
            joined.extend_from_slice(&chunk);
            let scan = scan_line_ids(&joined);
            let context = || {
                format!(
                    "repaint tail {:?}, first live chunk {:?}",
                    String::from_utf8_lossy(&strip_ansi(
                        &repaint[repaint.len().saturating_sub(60)..]
                    )),
                    String::from_utf8_lossy(&chunk[..chunk.len().min(60)]),
                )
            };
            // A marker of the wrong width can only come from joining two halves
            // that did not belong together, so it is a failure in its own right
            // and is reported as itself rather than as some invented line number.
            assert!(
                scan.malformed.is_empty(),
                "attach {attaches} handed a client a marker of the wrong width at \
                 {:?}: every id is {LINE_ID_DIGITS} digits, so this is two halves \
                 of different lines joined together ({})",
                scan.malformed,
                context(),
            );
            if scan.ids.len() < 3 {
                continue;
            }
            for (i, pair) in scan.ids.windows(2).enumerate() {
                assert_eq!(
                    pair[1],
                    pair[0] + 1,
                    "attach {attaches} handed a client a discontinuity at index {i}: \
                     L{} is followed by L{} ({})",
                    pair[0],
                    pair[1],
                    context(),
                );
            }
            checked += 1;
        }
        assert_eq!(
            checked, wanted,
            "only {checked} of {wanted} attaches could be checked (attempted \
             {attaches}), which is too few to mean anything"
        );
    }

    #[test]
    fn drop_kills_whole_process_group_so_a_surviving_grandchild_cannot_stall_it() {
        // The direct child backgrounds a grandchild that IGNORES SIGHUP and then
        // blocks reading the controlling terminal (`</dev/tty`, i.e. the PTY
        // slave), holding the slave open. `</dev/tty` is required: a shell
        // redirects a background job's stdin to /dev/null, so reading plain
        // stdin would hit immediate EOF and the grandchild would exit on its
        // own. Killing only the direct child (even combined with the kernel's
        // SIGHUP to the foreground process group when the session leader dies)
        // leaves that grandchild alive with the slave open, so the master read
        // never sees EOF and the reader thread never ends (the reaper gives up
        // on it and leaves it running). The fix SIGKILLs the whole process
        // group, which the grandchild cannot ignore, so the slave is released
        // and the reader exits. (POSIX `kill(-pgid)` + `setsid` behave the same
        // on Linux and macOS, so this holds on both.)
        let args = vec![
            "-c".to_string(),
            "sh -c 'trap \"\" HUP; echo GRANDKID_READY; read _x </dev/tty' & sleep 300".to_string(),
        ];
        let client =
            PtyClient::spawn("/bin/sh", &args, Path::new("."), 5, 40, 100).expect("spawn pty");

        // Wait until the grandchild has actually started and printed its marker
        // (proof it is running and holding the slave open) rather than
        // guessing with a fixed sleep. Without this, on a slow host the drop
        // could run before the grandchild grabs the slave, and the test would
        // pass without exercising the group kill at all.
        let mut grandchild_ready = false;
        for _ in 0..300 {
            if viewport_lines(&client.snapshot())
                .iter()
                .any(|line| line.contains("GRANDKID_READY"))
            {
                grandchild_ready = true;
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(10));
        }
        assert!(
            grandchild_ready,
            "grandchild did not start and hold the PTY slave within 3s"
        );

        let reader_exited = Arc::clone(&client.exited);
        // Run the drop on a worker thread so that, if a regression reintroduces
        // a hang, the test fails the assertion cleanly instead of blocking the
        // whole suite forever.
        let dropper = std::thread::spawn(move || drop(client));
        let start = Instant::now();
        while !dropper.is_finished() && start.elapsed() < std::time::Duration::from_secs(5) {
            std::thread::sleep(std::time::Duration::from_millis(20));
        }
        assert!(
            dropper.is_finished(),
            "PtyClient::drop is still blocked after {:?}; it must return promptly",
            start.elapsed()
        );
        dropper.join().expect("dropper thread panicked");
        assert!(
            reader_exits_after_drop(&reader_exited),
            "the reader thread never exited after drop: the drop must SIGKILL the \
             whole process group so a SIGHUP-ignoring grandchild cannot hold the \
             PTY slave open"
        );
    }

    #[test]
    fn pty_writer_send_never_blocks_when_the_write_stalls() {
        // The core of the deadlock fix. A child that has stopped reading its input
        // is modelled by a writer whose `write` blocks until released. The web
        // engine runs every request on one thread and forwards input through this
        // writer; `send` must return immediately regardless (queueing or dropping)
        // but never blocking the caller. (Done with a mock writer because a real
        // PTY's blocking is platform- and mode-dependent: macOS blocks the master
        // write when the slave input buffer fills, while a Linux tty in canonical
        // mode drops overflow at the line discipline instead, so flooding a real
        // PTY is not a reliable cross-platform reproduction.)
        struct BlockingWriter {
            gate: Arc<(Mutex<bool>, std::sync::Condvar)>,
        }
        impl Write for BlockingWriter {
            fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
                let (lock, cvar) = &*self.gate;
                let mut open = lock.lock().unwrap();
                while !*open {
                    open = cvar.wait(open).unwrap();
                }
                Ok(buf.len())
            }
            fn flush(&mut self) -> std::io::Result<()> {
                Ok(())
            }
        }

        let gate = Arc::new((Mutex::new(false), std::sync::Condvar::new()));
        let writer = PtyWriter::spawn(Box::new(BlockingWriter {
            gate: Arc::clone(&gate),
        }));

        // Flood past the queue cap from a worker thread; the writer thread is
        // wedged on the first write, so the queue fills and the rest is dropped,
        // but no `send` may block.
        let (done_tx, done_rx) = std::sync::mpsc::channel();
        let flooder = std::thread::spawn(move || {
            for _ in 0..(PTY_WRITE_QUEUE_CAP * 2) {
                writer.send(vec![b'x'; 64]);
            }
            let _ = done_tx.send(());
            writer
        });

        let finished = done_rx.recv_timeout(std::time::Duration::from_secs(5));

        // Release the stalled write so the writer thread can drain and exit, then
        // drop the writer (its Drop joins the thread) once observed.
        let set_gate = |open: bool| {
            let (lock, cvar) = &*gate;
            *lock.lock().unwrap() = open;
            cvar.notify_all();
        };
        set_gate(true);
        let writer = flooder.join().expect("flooder thread panicked");
        assert!(
            writer.take_input_drop_report(None),
            "the drops are reported"
        );
        assert!(!writer.take_input_drop_report(None), "once per episode");

        // Draining the queue ends the episode, so the next flood is a new one.
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
        while writer.input_drops.open.load(Ordering::Acquire) {
            assert!(
                std::time::Instant::now() < deadline,
                "the queue never drained"
            );
            std::thread::sleep(std::time::Duration::from_millis(5));
        }
        set_gate(false);
        for _ in 0..(PTY_WRITE_QUEUE_CAP * 2) {
            writer.send(vec![b'x'; 64]);
        }
        assert!(
            writer.take_input_drop_report(None),
            "a new episode is reported"
        );
        set_gate(true);
        drop(writer);

        assert!(
            finished.is_ok(),
            "PtyWriter::send blocked while the underlying write was stalled; it must \
             queue-or-drop and never block the calling thread"
        );
    }

    #[test]
    fn a_drop_once_the_warning_has_cleared_is_reported_again() {
        let episode = InputDropEpisode::default();
        let window = Some(Duration::from_secs(10));
        let long_ago = Instant::now()
            .checked_sub(Duration::from_secs(60))
            .expect("a minute-old instant");

        assert!(
            !episode.take_report(Instant::now(), window),
            "nothing dropped"
        );
        episode.note_drop();
        assert!(episode.take_report(long_ago, window), "a new episode");
        episode.note_drop();
        assert!(
            episode.take_report(Instant::now(), window),
            "a drop after the last warning cleared"
        );
        episode.note_drop();
        assert!(
            !episode.take_report(Instant::now(), window),
            "a drop while the warning is up"
        );
        assert!(!episode.take_report(Instant::now(), window), "no new drop");

        let without_auto_clear = InputDropEpisode::default();
        without_auto_clear.note_drop();
        assert!(without_auto_clear.take_report(long_ago, None));
        without_auto_clear.note_drop();
        assert!(!without_auto_clear.take_report(Instant::now(), None));
    }

    #[test]
    fn pty_writer_delivers_queued_bytes_in_order() {
        // Happy path: the writer thread must actually deliver queued bytes to the
        // underlying writer, in submission order.
        struct CollectingWriter {
            seen: Arc<Mutex<Vec<u8>>>,
        }
        impl Write for CollectingWriter {
            fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
                self.seen.lock().unwrap().extend_from_slice(buf);
                Ok(buf.len())
            }
            fn flush(&mut self) -> std::io::Result<()> {
                Ok(())
            }
        }

        let seen = Arc::new(Mutex::new(Vec::new()));
        let writer = PtyWriter::spawn(Box::new(CollectingWriter {
            seen: Arc::clone(&seen),
        }));
        writer.send(b"abc".to_vec());
        writer.send(b"def".to_vec());

        // Dropping the writer joins its thread, which guarantees every queued
        // chunk has been written, so this is the synchronization point, no sleep.
        drop(writer);
        let delivered = seen.lock().unwrap().clone();
        assert_eq!(
            delivered, b"abcdef",
            "queued bytes must be delivered to the underlying writer in order"
        );
    }

    #[test]
    fn write_bytes_delivers_input_to_a_child_that_reads_stdin() {
        // Happy-path guard for routing writes through a dedicated writer: the
        // bytes must still reach the child. The shell reads one line and echoes
        // it with a marker; we send the line and expect the marker back.
        let args = vec![
            "-c".to_string(),
            "printf READY; read line; printf 'GOT:%s' \"$line\"".to_string(),
        ];
        let mut client =
            PtyClient::spawn("/bin/sh", &args, Path::new("."), 5, 40, 100).expect("spawn pty");

        // Wait until the shell signals it has reached `read` (instead of a blind
        // sleep that can lose the race on a loaded host), then send the line.
        let mut ready = false;
        for _ in 0..200 {
            std::thread::sleep(std::time::Duration::from_millis(10));
            if viewport_lines(&client.snapshot())
                .iter()
                .any(|line| line.contains("READY"))
            {
                ready = true;
                break;
            }
        }
        assert!(ready, "shell did not reach `read` within 2s");
        client.write_bytes(b"hello\n").expect("write_bytes");

        for _ in 0..200 {
            std::thread::sleep(std::time::Duration::from_millis(10));
            if viewport_lines(&client.snapshot())
                .iter()
                .any(|line| line.contains("GOT:hello"))
            {
                let _ = client.try_wait();
                return;
            }
        }

        panic!(
            "expected the child to receive and echo the written input, got {:?}",
            viewport_lines(&client.snapshot())
        );
    }

    #[test]
    fn mouse_mode_off_by_default() {
        let terminal = TerminalState::with_scrollback(24, 80, 100);
        assert!(
            !terminal.has_mouse_mode(),
            "plain shell should not have mouse mode enabled"
        );
    }

    #[test]
    fn mouse_mode_on_after_enable_sequence() {
        let mut terminal = TerminalState::with_scrollback(24, 80, 100);
        // DECSET 1000: enable basic mouse reporting.
        terminal.process(b"\x1b[?1000h");
        assert!(
            terminal.has_mouse_mode(),
            "mouse mode should be enabled after DECSET 1000"
        );
    }

    #[test]
    fn mouse_mode_off_after_disable_sequence() {
        let mut terminal = TerminalState::with_scrollback(24, 80, 100);
        terminal.process(b"\x1b[?1000h");
        assert!(terminal.has_mouse_mode());

        terminal.process(b"\x1b[?1000l");
        assert!(
            !terminal.has_mouse_mode(),
            "mouse mode should be disabled after DECRST 1000"
        );
    }

    /// DECSET 1000 alone is click tracking, not drag tracking: a 1000-only
    /// child must not be handed motion reports a real emulator would never
    /// send it. 1002 (button-drag) and 1003 (any-motion) both count.
    #[test]
    fn mouse_drag_mode_requires_1002_or_1003() {
        let mut terminal = TerminalState::with_scrollback(24, 80, 100);
        assert!(!terminal.has_mouse_drag_mode(), "off by default");

        terminal.process(b"\x1b[?1000h");
        assert!(
            !terminal.has_mouse_drag_mode(),
            "click-only tracking (1000) must not enable motion reports"
        );

        terminal.process(b"\x1b[?1002h");
        assert!(
            terminal.has_mouse_drag_mode(),
            "button-drag tracking (1002) enables motion reports"
        );
        terminal.process(b"\x1b[?1002l");
        assert!(!terminal.has_mouse_drag_mode());

        terminal.process(b"\x1b[?1003h");
        assert!(
            terminal.has_mouse_drag_mode(),
            "any-motion tracking (1003) enables motion reports"
        );
    }

    #[test]
    fn bracketed_paste_off_by_default() {
        let terminal = TerminalState::with_scrollback(24, 80, 100);
        assert!(
            !terminal.has_bracketed_paste(),
            "a fresh terminal should not have bracketed paste enabled"
        );
    }

    #[test]
    fn bracketed_paste_tracks_decset_2004() {
        let mut terminal = TerminalState::with_scrollback(24, 80, 100);
        // DECSET 2004: the child asks for pastes wrapped in ESC[200~/201~.
        terminal.process(b"\x1b[?2004h");
        assert!(
            terminal.has_bracketed_paste(),
            "bracketed paste should be enabled after DECSET 2004"
        );
        terminal.process(b"\x1b[?2004l");
        assert!(
            !terminal.has_bracketed_paste(),
            "bracketed paste should be disabled after DECRST 2004"
        );
    }

    #[test]
    fn app_cursor_off_by_default() {
        let terminal = TerminalState::with_scrollback(24, 80, 100);
        assert!(
            !terminal.has_app_cursor(),
            "a fresh terminal should not have application cursor keys enabled"
        );
    }

    #[test]
    fn app_cursor_tracks_decset_1() {
        let mut terminal = TerminalState::with_scrollback(24, 80, 100);
        // DECSET 1 (DECCKM): the child asks for SS3 cursor keys (ESC O A..D).
        terminal.process(b"\x1b[?1h");
        assert!(
            terminal.has_app_cursor(),
            "application cursor keys should be enabled after DECSET 1"
        );
        terminal.process(b"\x1b[?1l");
        assert!(
            !terminal.has_app_cursor(),
            "application cursor keys should be disabled after DECRST 1"
        );
    }

    /// Simulates the Claude CLI plan-view scenario:
    ///  - Fill the terminal so there's scrollback history
    ///  - Draw 4 option labels at the bottom rows using cursor positioning
    ///  - Scroll up (user reads the plan) then scroll back to bottom
    ///  - Verify the option labels are still present and at the correct rows
    ///
    /// This tests whether `Term::scroll_display` round-tripping corrupts the
    /// grid content or cursor position that the child process last wrote.
    #[test]
    fn scroll_roundtrip_preserves_bottom_content() {
        let mut terminal = TerminalState::with_scrollback(10, 40, 200);

        // Fill enough lines to create scrollback history (simulate the plan text).
        for i in 0..20 {
            let line = format!("Plan line {i}\r\n");
            terminal.process(line.as_bytes());
        }

        // Now position cursor at rows 7-10 (bottom 4 rows of the 10-row viewport)
        // and draw the 4 option labels, simulating how a TUI app would draw them.
        // ESC[<row>;<col>H moves cursor to absolute position (1-indexed).
        // ESC[2K clears the entire line before writing.
        terminal.process(b"\x1b[7;1H\x1b[2K> Accept all edits");
        terminal.process(b"\x1b[8;1H\x1b[2KAccept and prompt");
        terminal.process(b"\x1b[9;1H\x1b[2KChange something");
        terminal.process(b"\x1b[10;1H\x1b[2KCustom input");

        // Snapshot before scrolling: this is the "known good" state.
        let before = terminal.snapshot();
        let before_lines = viewport_lines(&before);

        assert!(
            before_lines[6].contains("Accept all edits"),
            "row 7 should have first option, got: {:?}",
            before_lines[6]
        );
        assert!(
            before_lines[7].contains("Accept and prompt"),
            "row 8 should have second option, got: {:?}",
            before_lines[7]
        );
        assert!(
            before_lines[8].contains("Change something"),
            "row 9 should have third option, got: {:?}",
            before_lines[8]
        );
        assert!(
            before_lines[9].contains("Custom input"),
            "row 10 should have fourth option, got: {:?}",
            before_lines[9]
        );

        terminal.scroll(crate::pty::ScrollDirection::Up, 5);
        assert_eq!(terminal.scrollback_offset(), 5);

        // Verify the bottom options are NOT visible while scrolled (they're
        // below the viewport). This is expected: just confirming the scroll
        // actually shifted the view.
        let scrolled = terminal.snapshot();
        let scrolled_lines = viewport_lines(&scrolled);
        assert!(
            !scrolled_lines[9].contains("Custom input"),
            "bottom option should not be visible while scrolled up"
        );

        terminal.scroll(crate::pty::ScrollDirection::Down, 5);
        assert_eq!(
            terminal.scrollback_offset(),
            0,
            "should be back at live bottom"
        );

        let after = terminal.snapshot();
        let after_lines = viewport_lines(&after);

        // The critical assertions: content at the bottom rows must be identical
        // to what was there before scrolling.
        assert_eq!(
            before_lines[6], after_lines[6],
            "row 7 content changed after scroll round-trip"
        );
        assert_eq!(
            before_lines[7], after_lines[7],
            "row 8 content changed after scroll round-trip"
        );
        assert_eq!(
            before_lines[8], after_lines[8],
            "row 9 content changed after scroll round-trip"
        );
        assert_eq!(
            before_lines[9], after_lines[9],
            "row 10 content changed after scroll round-trip"
        );

        // Also verify cursor position is preserved: the child process left
        // the cursor at row 10 after writing "Custom input". After scroll
        // round-trip, the cursor should still be at the same viewport position.
        let cursor_before = before.cursor;
        let cursor_after = after.cursor;
        assert_eq!(
            cursor_before, cursor_after,
            "cursor position changed after scroll round-trip: before={cursor_before:?}, after={cursor_after:?}"
        );
    }

    /// Verify that when scrolled up by 1, the snapshot still contains the
    /// options that remain in the viewport (all but the very last row).
    /// This tests whether the snapshot faithfully captures styled content
    /// at the bottom of the viewport during partial scrolling.
    #[test]
    fn scroll_up_by_one_preserves_visible_bottom_rows() {
        let mut terminal = TerminalState::with_scrollback(10, 40, 200);

        for i in 0..20 {
            terminal.process(format!("Plan line {i}\r\n").as_bytes());
        }

        // Draw 4 options at the bottom using cursor positioning + reverse video
        // to simulate styled TUI options (bold, reverse, etc.).
        terminal.process(b"\x1b[7;1H\x1b[2K\x1b[1m> Accept all edits\x1b[0m");
        terminal.process(b"\x1b[8;1H\x1b[2K  Accept and prompt");
        terminal.process(b"\x1b[9;1H\x1b[2K  Change something");
        terminal.process(b"\x1b[10;1H\x1b[2K  Custom input");

        terminal.scroll(crate::pty::ScrollDirection::Up, 1);
        assert_eq!(terminal.scrollback_offset(), 1);

        let scrolled = terminal.snapshot();
        let lines = viewport_lines(&scrolled);

        // The bottom row scrolled off; the other three remain.
        let has_accept_all = lines.iter().any(|l| l.contains("Accept all edits"));
        let has_accept_prompt = lines.iter().any(|l| l.contains("Accept and prompt"));
        let has_change = lines.iter().any(|l| l.contains("Change something"));
        let has_custom = lines.iter().any(|l| l.contains("Custom input"));

        assert!(
            has_accept_all,
            "\"Accept all edits\" should still be visible when scrolled up by 1. Lines: {lines:?}"
        );
        assert!(
            has_accept_prompt,
            "\"Accept and prompt\" should still be visible when scrolled up by 1. Lines: {lines:?}"
        );
        assert!(
            has_change,
            "\"Change something\" should still be visible when scrolled up by 1. Lines: {lines:?}"
        );
        assert!(
            !has_custom,
            "\"Custom input\" (bottom row) should NOT be visible when scrolled up by 1. Lines: {lines:?}"
        );

        // Verify the snapshot actually has non-empty cells for those rows
        // (not just whitespace). This catches the case where the grid is
        // fine but the snapshot iteration skips or blanks styled cells.
        let accept_cells: Vec<_> = scrolled
            .cells
            .iter()
            .filter(|c| c.symbol == "A" || c.symbol == ">" || c.symbol == "C")
            .collect();
        assert!(
            !accept_cells.is_empty(),
            "snapshot should contain non-whitespace cells for the option rows"
        );
    }

    /// Same as above but with a larger scroll distance that goes all the way
    /// to the top of history, then back. Tests the extreme case.
    #[test]
    fn scroll_to_top_and_back_preserves_bottom_content() {
        let mut terminal = TerminalState::with_scrollback(10, 40, 200);

        // Generate enough content for substantial scrollback.
        for i in 0..50 {
            let line = format!("Line {i}\r\n");
            terminal.process(line.as_bytes());
        }

        terminal.process(b"\x1b[9;1H\x1b[2KOption A");
        terminal.process(b"\x1b[10;1H\x1b[2KOption B");

        let before = terminal.snapshot();
        let before_lines = viewport_lines(&before);

        let history = terminal.term.grid().history_size();
        terminal.scroll(crate::pty::ScrollDirection::Up, history);
        terminal.scroll(crate::pty::ScrollDirection::Down, history);
        assert_eq!(terminal.scrollback_offset(), 0);

        let after = terminal.snapshot();
        let after_lines = viewport_lines(&after);

        assert_eq!(
            before_lines, after_lines,
            "viewport content should be identical after full scroll round-trip"
        );
        assert_eq!(
            before.cursor, after.cursor,
            "cursor should be identical after full scroll round-trip"
        );
    }

    #[test]
    fn snapshot_into_reuses_capacity() {
        let mut terminal = TerminalState::with_scrollback(3, 12, 100);
        terminal.process(b"hello\r\nworld\r\n");

        let mut buf = TerminalSnapshot::empty();
        terminal.snapshot_into(&mut buf, crate::pty::Hyperlinks::Collect);
        let cap_after_first = buf.cells.capacity();
        assert!(!buf.cells.is_empty(), "first snapshot should have cells");

        terminal.process(b"more\r\n");
        terminal.snapshot_into(&mut buf, crate::pty::Hyperlinks::Collect);
        assert_eq!(
            buf.cells.capacity(),
            cap_after_first,
            "Vec capacity should be reused across snapshot_into calls"
        );
        assert!(!buf.cells.is_empty());
    }

    #[test]
    fn snapshot_into_matches_snapshot() {
        let mut terminal = TerminalState::with_scrollback(3, 12, 100);
        terminal.process(b"hello\r\nworld\r\n");

        let owned = terminal.snapshot();
        let mut buf = TerminalSnapshot::empty();
        terminal.snapshot_into(&mut buf, crate::pty::Hyperlinks::Collect);

        assert_eq!(owned.rows, buf.rows);
        assert_eq!(owned.cols, buf.cols);
        assert_eq!(owned.scrollback_offset, buf.scrollback_offset);
        assert_eq!(owned.scrollback_total, buf.scrollback_total);
        assert_eq!(owned.cells.len(), buf.cells.len());
        for (a, b) in owned.cells.iter().zip(buf.cells.iter()) {
            assert_eq!(a.row, b.row);
            assert_eq!(a.col, b.col);
            assert_eq!(a.symbol, b.symbol);
            assert_eq!(a.fg, b.fg);
            assert_eq!(a.bg, b.bg);
            assert_eq!(a.modifier, b.modifier);
        }
    }

    #[test]
    fn compact_string_symbol_handles_ascii_and_multibyte() {
        let mut terminal = TerminalState::with_scrollback(2, 8, 100);
        terminal.process("Aé".as_bytes());

        let snapshot = terminal.snapshot();
        let a_cell = snapshot
            .cells
            .iter()
            .find(|c| c.symbol == "A")
            .expect("should have cell for A");
        let e_cell = snapshot
            .cells
            .iter()
            .find(|c| c.symbol == "é")
            .expect("should have cell for é");

        assert_eq!(a_cell.symbol.len(), 1);
        assert_eq!(e_cell.symbol.len(), 2); // é is 2 bytes in UTF-8
    }

    #[test]
    fn dirty_flag_skips_rebuild_when_unchanged() {
        let dirty = Arc::new(AtomicBool::new(true));
        let mut terminal = TerminalState::with_scrollback(3, 12, 100);
        terminal.process(b"hello\r\n");

        assert!(dirty.swap(false, Ordering::AcqRel));
        let mut buf = TerminalSnapshot::empty();
        terminal.snapshot_into(&mut buf, crate::pty::Hyperlinks::Collect);
        assert!(!buf.cells.is_empty());

        assert!(
            !dirty.swap(false, Ordering::AcqRel),
            "dirty flag should be false when no new data arrived"
        );
    }

    #[test]
    fn dirty_flag_set_after_process() {
        let dirty = Arc::new(AtomicBool::new(true));

        assert!(dirty.swap(false, Ordering::AcqRel));

        dirty.store(true, Ordering::Release);
        assert!(
            dirty.swap(false, Ordering::AcqRel),
            "dirty flag should be true after data arrives"
        );
    }

    #[test]
    fn alt_screen_off_by_default() {
        let terminal = TerminalState::with_scrollback(24, 80, 100);
        assert!(
            !terminal.is_alt_screen(),
            "plain shell should not be on the alternate screen"
        );
    }

    #[test]
    fn alt_screen_on_after_enter_sequence() {
        let mut terminal = TerminalState::with_scrollback(24, 80, 100);
        // DECSET 1049: enter alternate screen buffer.
        terminal.process(b"\x1b[?1049h");
        assert!(
            terminal.is_alt_screen(),
            "alt-screen should be active after DECSET 1049"
        );
    }

    #[test]
    fn alt_screen_off_after_exit_sequence() {
        let mut terminal = TerminalState::with_scrollback(24, 80, 100);
        terminal.process(b"\x1b[?1049h");
        assert!(terminal.is_alt_screen());

        terminal.process(b"\x1b[?1049l");
        assert!(
            !terminal.is_alt_screen(),
            "alt-screen should be inactive after DECRST 1049"
        );
    }

    #[test]
    fn every_text_attribute_reaches_the_sgr_sequence_in_order() {
        let bold_and_struck = CellModifier::BOLD | CellModifier::CROSSED_OUT;
        let all = CellModifier::BOLD
            | CellModifier::DIM
            | CellModifier::ITALIC
            | CellModifier::UNDERLINED
            | CellModifier::REVERSED
            | CellModifier::CROSSED_OUT;
        assert_eq!(
            sgr_sequence(CellColor::Red, CellColor::Reset, bold_and_struck),
            "\x1b[1;9;31;49m"
        );
        assert_eq!(
            sgr_sequence(CellColor::Reset, CellColor::Reset, all),
            "\x1b[1;2;3;4;7;9;39;49m"
        );
    }

    fn repaint_cell(row: u16, col: u16, symbol: &str, fg: CellColor) -> SnapshotCell {
        SnapshotCell {
            row,
            col,
            symbol: CompactString::from(symbol),
            fg,
            bg: CellColor::Reset,
            modifier: CellModifier::default(),
            link: None,
        }
    }

    #[test]
    fn repaint_emits_alt_screen_clear_position_color_and_text() {
        let snapshot = TerminalSnapshot {
            rows: 1,
            cols: 3,
            scrollback_offset: 0,
            scrollback_total: 0,
            cursor: Some(SnapshotCursor { row: 0, col: 2 }),
            cells: vec![
                repaint_cell(0, 0, "H", CellColor::Red),
                repaint_cell(0, 1, "i", CellColor::Red),
            ],
            links: Vec::new(),
        };
        let bytes = synthesize_repaint(&snapshot, ScreenBuffer::Alternate, ScrollRegion::full(1));
        let text = String::from_utf8(bytes).expect("utf8");

        assert!(
            text.starts_with("\x1b[?1049h"),
            "no alt-screen enter: {text:?}"
        );
        assert!(text.contains("\x1b[2J"), "no clear: {text:?}");
        assert!(text.contains("\x1b[1;1H"), "no home position: {text:?}");
        assert!(text.contains("31"), "no red fg sgr: {text:?}");
        assert!(text.contains("Hi"), "text not contiguous: {text:?}");
        assert!(
            text.trim_end().ends_with("\x1b[1;3H"),
            "cursor not restored: {text:?}"
        );
    }

    #[test]
    fn repaint_without_alt_screen_has_no_alt_enter() {
        let snapshot = TerminalSnapshot {
            rows: 1,
            cols: 1,
            scrollback_offset: 0,
            scrollback_total: 0,
            cursor: None,
            cells: vec![repaint_cell(0, 0, "x", CellColor::Reset)],
            links: Vec::new(),
        };
        let bytes = synthesize_repaint(&snapshot, ScreenBuffer::Primary, ScrollRegion::full(1));
        let text = String::from_utf8(bytes).expect("utf8");
        assert!(
            !text.contains("\x1b[?1049h"),
            "unexpected alt-screen enter: {text:?}"
        );
        assert!(text.contains('x'));
    }

    /// A clone of the writer's `SyncSender` (just as the reader thread holds)
    /// must NOT prevent `PtyWriter::drop` from stopping the writer thread
    /// promptly: `Drop` sends an explicit `Shutdown`, so the thread exits
    /// regardless of surviving clones.
    #[test]
    fn pty_writer_drop_exits_promptly_with_a_surviving_sender_clone() {
        // A no-op writer: we are only testing shutdown timing, not data delivery.
        struct NullWriter;
        impl Write for NullWriter {
            fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
                Ok(buf.len())
            }
            fn flush(&mut self) -> std::io::Result<()> {
                Ok(())
            }
        }

        let writer = PtyWriter::spawn(Box::new(NullWriter));
        // Clone the sender, simulating the reader thread's hold on it. Keep
        // this clone alive across the drop so it cannot cause a disconnect.
        let sender = writer.sender();

        let start = std::time::Instant::now();
        drop(writer);
        let elapsed = start.elapsed();

        // The explicit Shutdown makes teardown near-instantaneous. A 2s ceiling
        // is generous for a loaded CI host while still catching a genuine hang.
        assert!(
            elapsed < std::time::Duration::from_secs(2),
            "PtyWriter::drop took {elapsed:?} with a surviving sender clone; \
             the Shutdown signal must make the writer thread exit regardless of \
             remaining sender clones (no channel-disconnect deadlock)"
        );
        // Verify the clone is still alive (i.e. this was a real test of the hazard,
        // not one where Rust happened to drop `sender` before `writer`).
        drop(sender);
    }

    /// Dropping the guard removes the subscriber immediately, before any PTY
    /// output arrives. The receiver must observe disconnection via `Err`.
    #[test]
    fn dropping_the_guard_removes_subscriber_without_output() {
        let args = vec!["-c".to_string(), "cat".to_string()];
        let client =
            PtyClient::spawn("/bin/sh", &args, Path::new("."), 5, 40, 100).expect("spawn pty");
        let (guard, rx) = client.subscribe();
        drop(guard);
        assert!(
            rx.recv().is_err(),
            "receiver should observe disconnection after guard is dropped"
        );
    }

    /// Dropping one guard removes only its subscriber; the other remains live.
    #[test]
    fn dropping_one_guard_keeps_the_other_subscriber() {
        let args = vec!["-c".to_string(), "cat".to_string()];
        let client =
            PtyClient::spawn("/bin/sh", &args, Path::new("."), 5, 40, 100).expect("spawn pty");
        let (g1, rx1) = client.subscribe();
        let (_g2, rx2) = client.subscribe();
        drop(g1);
        assert!(
            rx1.recv().is_err(),
            "rx1 should observe disconnection after g1 is dropped"
        );
        assert!(
            matches!(rx2.try_recv(), Err(std::sync::mpsc::TryRecvError::Empty)),
            "rx2 should still be live (Empty), not disconnected"
        );
    }

    /// A disowned background job of an interactive shell lives in a process
    /// group of its own and keeps the terminal open after the shell exits. The
    /// group kill in `Drop` cannot reach it, so dropping the client must not
    /// wait for the reader thread to see end of input, or it waits for as long
    /// as the job runs: the engine thread, frozen.
    // Linux only: macOS revokes a terminal when its session leader exits, so
    // no job can hold it open past the shell and the reader reaches end of
    // input with the reap. The drop not waiting runs on macOS in
    // `dropping_a_pty_never_waits_on_a_reader_that_has_not_ended`.
    #[cfg(target_os = "linux")]
    #[test]
    fn dropping_a_pty_never_waits_on_a_disowned_job_holding_it_open() {
        let dir = tempfile::tempdir().expect("tempdir");
        let pidfile = dir.path().join("job.pid");
        let mut client = PtyClient::spawn_with_env(
            "bash",
            &[
                "--norc".to_string(),
                "--noprofile".to_string(),
                "-i".to_string(),
            ],
            dir.path(),
            24,
            80,
            100,
            &[],
        )
        .expect("spawn bash");
        client
            .write_bytes(b"sleep 30 & echo $! > job.pid; disown; exit\n")
            .expect("type into bash");
        let deadline = Instant::now() + Duration::from_secs(10);
        while client.try_wait().is_none() {
            assert!(Instant::now() < deadline, "bash never exited");
            thread::sleep(Duration::from_millis(20));
        }
        let job: i32 = std::fs::read_to_string(&pidfile)
            .expect("job pid")
            .trim()
            .parse()
            .expect("numeric pid");
        let job_pid = rustix::process::Pid::from_raw(job).expect("pid");
        assert!(
            rustix::process::test_kill_process(job_pid).is_ok(),
            "the disowned job outlives the shell"
        );
        assert!(!client.is_exited(), "and it holds the terminal open");

        let (tx, rx) = std::sync::mpsc::channel();
        thread::spawn(move || {
            drop(client);
            let _ = tx.send(());
        });
        let dropped = rx.recv_timeout(Duration::from_secs(5));
        let _ = rustix::process::kill_process(job_pid, rustix::process::Signal::KILL);
        assert!(
            dropped.is_ok(),
            "dropping the client must not wait on the job that holds the terminal"
        );
    }
}
