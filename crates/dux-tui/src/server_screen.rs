//! The server status screen the binary shows while the TUI↔server flip serves
//! the web UI in this process, with a live view of the server's console.

use crate::numeric::usize_to_u16_wrapping;
use std::collections::VecDeque;
use std::io::{Write, stdout};
use std::os::fd::BorrowedFd;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Instant;

use anyhow::Result;
use crossterm::event::{Event, KeyEvent, KeyEventKind};
use crossterm::{cursor, execute, terminal};
use ratatui::layout::{Alignment, Constraint, Direction, Layout, Rect};
use ratatui::style::{Modifier, Style};
use ratatui::text::{Line, Span};
use ratatui::widgets::{Block, BorderType, Borders, Clear, Padding, Paragraph, Wrap};

use crate::app::ASCII_LOGO;
use crate::app::components::wrap_lines::display_width;
use crate::app::components::{
    Hint, HintTone, fitted_hint_spans, render_scroll_indicator, wrap_styled_lines,
};
use crate::keybindings::{Action, BindingScope, RuntimeBindings};
use crate::theme::{Glyphs, Theme};
use dux_core::activity::ActivityRing;
use dux_core::config::{DuxPaths, KeysConfig};
use dux_core::serve_log::{LogLine, LogRole, LogTone};

/// What the status screen asks the binary to do after a tick. The binary maps
/// these straight onto `dux_web::ServerTick`.
#[derive(Debug)]
pub enum ServerScreenTick {
    /// No exit key pressed: keep serving.
    Continue,
    /// The keys bound to close: stop the server and flip back to the TUI.
    ReturnToTui,
    /// The keys bound to quit: quit dux entirely.
    QuitProcess,
}

/// Semantic role for a header line, mapped to concrete [`Theme`] fields when
/// building spans; keeping the content builder terminal-free makes it unit-testable.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Role {
    /// The "dux" wordmark, accent-styled and bold.
    Logo,
    /// Primary heading ("dux server running").
    Heading,
    /// The URL, accent/emphasis and bold.
    Url,
    /// Muted secondary text (the uptime line).
    Muted,
    /// Vertical spacer (empty line).
    Spacer,
}

/// A single header line: a sequence of `(text, role)` segments.
type ScreenLine = Vec<(String, Role)>;

/// Where the log view sits in wrapped rows counted up from the newest line, so
/// a line arriving below does not move a scrolled-back view.
#[derive(Debug, Default, Clone, PartialEq, Eq)]
struct LogScroll {
    /// Rows between the bottom of the view and the newest row. 0 follows.
    offset: usize,
    /// Lines that arrived below while scrolled back, for the "new lines" note.
    unseen: usize,
}

impl LogScroll {
    fn following(&self) -> bool {
        self.offset == 0
    }

    /// Lines arrived: a following view moves with them; a scrolled-back one
    /// moves its offset past the rows they took and counts them.
    fn lines_arrived(&mut self, lines: usize, rows: usize) {
        if !self.following() {
            self.offset += rows;
            self.unseen += lines;
        }
    }

    fn line_up(&mut self, viewport: usize, total: usize) {
        self.offset = (self.offset + 1).min(max_offset(viewport, total));
    }

    fn line_down(&mut self) {
        self.offset = self.offset.saturating_sub(1);
        if self.following() {
            self.unseen = 0;
        }
    }

    fn page_up(&mut self, viewport: usize, total: usize) {
        self.offset = (self.offset + page(viewport)).min(max_offset(viewport, total));
    }

    fn page_down(&mut self, viewport: usize) {
        self.offset = self.offset.saturating_sub(page(viewport));
        if self.following() {
            self.unseen = 0;
        }
    }

    fn top(&mut self, viewport: usize, total: usize) {
        self.offset = max_offset(viewport, total);
    }

    fn bottom(&mut self) {
        self.offset = 0;
        self.unseen = 0;
    }

    /// Keep the offset inside what there is to show (lines dropped off the top
    /// of the buffer, a resize). Returns the first row of the window.
    fn clamp(&mut self, viewport: usize, total: usize) -> usize {
        self.offset = self.offset.min(max_offset(viewport, total));
        if self.following() {
            self.unseen = 0;
        }
        total.saturating_sub(viewport).saturating_sub(self.offset)
    }
}

/// One page is the viewport less a row of overlap, so a reader keeps their place.
fn page(viewport: usize) -> usize {
    viewport.saturating_sub(1).max(1)
}

fn max_offset(viewport: usize, total: usize) -> usize {
    total.saturating_sub(viewport)
}

/// What a key does on this screen: leave it, scroll the log, or nothing.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ScreenKey {
    Exit(ExitKind),
    Scroll(Action),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum ExitKind {
    ReturnToTui,
    QuitProcess,
}

/// The viewer's own copy of the log, wrapped and ready to draw; a sync copies
/// and wraps only the lines that arrived.
struct LogView {
    capacity: usize,
    /// The width the rows were wrapped at; 0 until the first draw measures it.
    width: usize,
    generation: u64,
    pin_version: u64,
    lines: VecDeque<LogLine>,
    /// How many rows each line in `lines` wrapped to, so eviction drops exactly
    /// its rows.
    line_rows: VecDeque<usize>,
    rows: VecDeque<Line<'static>>,
    /// The pinned startup lines (warnings and banner) and their rows.
    pinned: Vec<LogLine>,
    pinned_rows: Vec<Line<'static>>,
    /// The icon set the lines' markers are drawn in.
    glyphs: &'static Glyphs,
    /// Lines wrapped so far, so a test can see that a sync wraps only what is
    /// new.
    #[cfg(test)]
    wrapped: usize,
}

/// What a sync brought in at the bottom of the log.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
struct Arrived {
    lines: usize,
    rows: usize,
}

/// Whether the log panel's pinned rows stay put above the scrolling part.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum PinnedRows {
    /// They stay on screen; only the rest scrolls.
    Stuck,
    /// They scroll with the rest.
    Scrolling,
}
impl LogView {
    fn new(capacity: usize, glyphs: &'static Glyphs) -> Self {
        Self {
            capacity: capacity.max(1),
            width: 0,
            generation: 0,
            pin_version: 0,
            lines: VecDeque::new(),
            line_rows: VecDeque::new(),
            rows: VecDeque::new(),
            pinned: Vec::new(),
            pinned_rows: Vec::new(),
            glyphs,
            #[cfg(test)]
            wrapped: 0,
        }
    }

    fn wrap(&mut self, line: &LogLine, theme: &Theme) -> Vec<Line<'static>> {
        #[cfg(test)]
        {
            self.wrapped += 1;
        }
        if self.width == 0 {
            return Vec::new();
        }
        wrap_styled_lines(&[log_line(line, theme, self.glyphs)], self.width)
    }

    /// Bring the copy up to date with `ring`, copying only what arrived; a
    /// changed pin version reads the whole log again.
    fn sync(&mut self, ring: &ActivityRing, theme: &Theme) -> Arrived {
        if ring.pin_version() != self.pin_version {
            self.pin_version = ring.pin_version();
            self.pinned = ring.pinned();
            let (generation, lines) = ring.lines_since(0);
            self.generation = generation;
            self.lines = lines.into();
            self.rewrap(theme);
            return Arrived::default();
        }
        if ring.generation() == self.generation {
            return Arrived::default();
        }
        let (generation, new) = ring.lines_since(self.generation);
        self.generation = generation;
        let mut arrived = Arrived::default();
        for line in new {
            let rows = self.wrap(&line, theme);
            arrived.lines += 1;
            arrived.rows += rows.len();
            self.line_rows.push_back(rows.len());
            self.rows.extend(rows);
            self.lines.push_back(line);
        }
        while self.lines.len() > self.capacity {
            self.lines.pop_front();
            let gone = self.line_rows.pop_front().unwrap_or(0);
            self.rows.drain(..gone.min(self.rows.len()));
        }
        arrived
    }

    /// Wrap everything again at `width` if it changed.
    fn set_width(&mut self, width: usize, theme: &Theme) {
        if width != self.width {
            self.width = width;
            self.rewrap(theme);
        }
    }

    fn rewrap(&mut self, theme: &Theme) {
        let lines: Vec<LogLine> = self.lines.iter().cloned().collect();
        self.rows.clear();
        self.line_rows.clear();
        for line in &lines {
            let rows = self.wrap(line, theme);
            self.line_rows.push_back(rows.len());
            self.rows.extend(rows);
        }
        let pinned = self.pinned.clone();
        self.pinned_rows = pinned
            .iter()
            .flat_map(|line| self.wrap(line, theme))
            .collect();
    }

    /// Whether the pinned startup stays on top while the rest scrolls: only
    /// while it fits in half the panel.
    fn pinned_sticks(&self, panel_rows: usize) -> bool {
        self.pinned_rows.len() <= panel_rows / 2
    }

    /// Rows that scroll, given whether the pinned startup sticks.
    fn scroll_total(&self, pinned: PinnedRows) -> usize {
        if pinned == PinnedRows::Stuck {
            self.rows.len()
        } else {
            self.pinned_rows.len() + self.rows.len()
        }
    }

    /// How many whole lines of the bounded log lie entirely after scrolling row
    /// `end`.
    fn lines_below(&self, pinned: PinnedRows, end: usize) -> usize {
        let mut rows_below = self.scroll_total(pinned).saturating_sub(end);
        let mut lines = 0;
        for rows in self.line_rows.iter().rev() {
            if *rows > rows_below {
                break;
            }
            rows_below -= rows;
            lines += 1;
        }
        lines
    }

    /// Clone the scrolling rows `start..end` for drawing, and nothing else.
    fn scroll_window(&self, pinned: PinnedRows, start: usize, end: usize) -> Vec<Line<'static>> {
        let pinned = if pinned == PinnedRows::Stuck {
            0
        } else {
            self.pinned_rows.len()
        };
        (start..end)
            .map(|i| {
                if i < pinned {
                    self.pinned_rows[i].clone()
                } else {
                    self.rows[i - pinned].clone()
                }
            })
            .collect()
    }
}

/// Where the status screen's terminal stands: frames draw only while it is
/// held, and a restore marks it released under the same lock.
struct TerminalGate {
    released: Mutex<bool>,
}

impl TerminalGate {
    const fn new() -> Self {
        Self {
            released: Mutex::new(true),
        }
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, bool> {
        self.released
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    /// The screen took the terminal: frames may be drawn.
    fn hold(&self) {
        *self.lock() = false;
    }

    /// Run `restore` once, and stop any later frame.
    fn release(&self, restore: impl FnOnce()) {
        let mut released = self.lock();
        if !*released {
            restore();
            *released = true;
        }
    }

    /// Run `draw` only while the terminal is held. `None` when it was handed
    /// back.
    fn draw_while_held<R>(&self, draw: impl FnOnce() -> R) -> Option<R> {
        let released = self.lock();
        if *released { None } else { Some(draw()) }
    }
}

/// The one gate: there is one terminal.
static TERMINAL_GATE: TerminalGate = TerminalGate::new();

/// The interactive server status screen. Owns the terminal raw/alt-screen
/// lifecycle for as long as it lives and restores everything in `Drop`.
pub struct ServerStatusScreen {
    terminal: crate::screen_backend::ScreenTerminal,
    theme: Theme,
    bindings: RuntimeBindings,
    /// Every bound URL, shown in the header so the user can pick one.
    urls: Vec<String>,
    /// The live URL list version last drawn, so the header redraws when the
    /// serve publishes a new list.
    urls_version: u64,
    started: Instant,
    /// Uptime second most recently drawn, so [`Self::tick`] redraws only when
    /// the visible value actually changes (wall-clock, not per engine-loop tick).
    last_drawn_secs: u64,
    /// The shared line buffer fed by the web console.
    activity: ActivityRing,
    view: LogView,
    /// How many browsers are connected, as last drawn.
    browsers: usize,
    scroll: LogScroll,
    /// The scrolling area's height and whether the startup stuck on top, at the
    /// last draw, for sizing a page between draws.
    log_rows: usize,
    sticky: bool,
    /// Set when the view changed (a scroll, a resize) so the next tick redraws.
    dirty: bool,
    /// Shutdown-in-progress status (e.g. "Stopping 2 agents..."), shown on its
    /// own muted line under the exit hints once teardown starts.
    shutdown_message: Option<String>,
    /// Whether the shutdown's wait is over: its first message is the start (the
    /// wait begins), the next is the result (the wait has ended).
    shutdown_done: bool,
    keys: ScreenKeys,
}

impl std::fmt::Debug for ServerStatusScreen {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ServerStatusScreen")
            .field("urls", &self.urls)
            .field("browsers", &self.browsers)
            .field("shutdown_message", &self.shutdown_message)
            .finish_non_exhaustive()
    }
}

impl ServerStatusScreen {
    /// Enter raw mode, the alternate screen and a hidden cursor, load the theme
    /// and bindings, and draw the first frame; the binary falls back to a plain line.
    ///
    /// # Errors
    ///
    /// When the terminal refuses raw mode or the alternate screen, or the
    /// first frame cannot be drawn.
    pub fn new(
        urls: &[String],
        theme_name: &str,
        paths: &DuxPaths,
        keys: &KeysConfig,
        icons: crate::theme::IconSet,
        activity: ActivityRing,
    ) -> Result<Self> {
        let theme = screen_theme(theme_name, paths, icons);

        // `Drop` runs only once `Self` exists, so `enter_terminal` undoes a
        // partial setup itself when it fails.
        let terminal = enter_terminal()?;
        TERMINAL_GATE.hold();

        let mut screen = Self {
            terminal,
            theme,
            bindings: RuntimeBindings::from_keys_config(keys),
            urls: urls.to_vec(),
            urls_version: 0,
            started: Instant::now(),
            last_drawn_secs: 0,
            view: log_view(&activity, icons),
            activity,
            browsers: 0,
            scroll: LogScroll::default(),
            log_rows: 0,
            sticky: true,
            dirty: false,
            shutdown_message: None,
            shutdown_done: false,
            keys: ScreenKeys::new(),
        };
        screen.sync();
        screen.draw(0)?;
        Ok(screen)
    }

    /// Non-blocking poll: drain input, act on exit and scroll keys, and redraw
    /// when something visible changed; a failed redraw is retried on the next tick.
    pub fn tick(&mut self) -> ServerScreenTick {
        let bindings = &self.bindings;
        let mut scrolls = Vec::new();
        let terminal = crate::terminal_input::terminal();
        let exit = read_screen_keys(&mut self.keys, terminal, |key| {
            match screen_key(key, bindings) {
                Some(ScreenKey::Exit(exit)) => Some(exit),
                Some(ScreenKey::Scroll(action)) => {
                    scrolls.push(action);
                    None
                }
                None => None,
            }
        });
        for action in scrolls {
            self.scroll_by(action);
        }
        match exit {
            Some(ExitKind::ReturnToTui) => return ServerScreenTick::ReturnToTui,
            Some(ExitKind::QuitProcess) => return ServerScreenTick::QuitProcess,
            None => {}
        }
        if self.keys.take_resized() {
            self.dirty = true;
        }

        let secs = self.started.elapsed().as_secs();
        if self.sync() {
            self.dirty = true;
        }
        if self.activity.browsers() != self.browsers {
            self.browsers = self.activity.browsers();
            self.dirty = true;
        }
        if !self.dirty && secs == self.last_drawn_secs {
            return ServerScreenTick::Continue;
        }
        // Only clear the dirty state on a successful draw; a failed render is
        // retried on the next tick instead of being silently skipped.
        if self.draw(secs).is_ok() {
            self.last_drawn_secs = secs;
            self.dirty = false;
        }
        ServerScreenTick::Continue
    }

    /// Show a persistent shutdown status line under the exit hints and redraw at
    /// once, picking up the log line the console just recorded.
    pub fn show_shutdown_message(&mut self, message: impl Into<String>) {
        self.shutdown_done = self.shutdown_message.is_some();
        self.shutdown_message = Some(message.into());
        self.sync();
        let secs = self.started.elapsed().as_secs();
        let _ = self.draw(secs);
    }

    /// One turn of the quit's wait for the children: read keys (the quit key
    /// arrives in raw mode as a key, not a signal), scroll the log, redraw, and
    /// report a force quit.
    pub fn shutdown_tick(&mut self) -> bool {
        let terminal = crate::terminal_input::terminal();
        let keys = &mut self.keys;
        let mut turn = shutdown_turn(
            std::iter::from_fn(|| keys.next_event(terminal)),
            &self.bindings,
        );
        turn.redraw |= self.keys.take_resized();
        for action in &turn.scrolls {
            self.scroll_by(*action);
        }
        if turn.redraw || self.sync() {
            self.dirty = true;
        }
        if self.dirty {
            let secs = self.started.elapsed().as_secs();
            if self.draw(secs).is_ok() {
                self.dirty = false;
            }
        }
        turn.force
    }

    /// Bring the view up to date and tell the scroll position how much arrived,
    /// so a view that is scrolled back holds still. Whether anything changed.
    fn sync(&mut self) -> bool {
        let before = (self.view.generation, self.view.pin_version);
        let arrived = self.view.sync(&self.activity, &self.theme);
        self.scroll.lines_arrived(arrived.lines, arrived.rows);
        // The header's URL list moves on its own counter (a rename, the
        // Tailscale leg coming and going), not with the log's lines.
        let urls_version = self.activity.urls_version();
        let urls_moved = urls_version != self.urls_version;
        self.urls_version = urls_version;
        urls_moved || before != (self.view.generation, self.view.pin_version)
    }

    fn scroll_by(&mut self, action: Action) {
        let total = self.view.scroll_total(if self.sticky {
            PinnedRows::Stuck
        } else {
            PinnedRows::Scrolling
        });
        let viewport = self.log_rows.max(1);
        match action {
            Action::ScrollLineUp => self.scroll.line_up(viewport, total),
            Action::ScrollLineDown => self.scroll.line_down(),
            Action::ScrollPageUp => self.scroll.page_up(viewport, total),
            Action::ScrollPageDown => self.scroll.page_down(viewport),
            Action::ScrollToTop => self.scroll.top(viewport, total),
            Action::ScrollToBottom => self.scroll.bottom(),
            _ => return,
        }
        self.dirty = true;
    }

    /// Draw one frame: the header (logo + status), the log panel, and the
    /// footer hints. Nothing is drawn once the terminal has been handed back.
    fn draw(&mut self, uptime_secs: u64) -> Result<()> {
        let theme = &self.theme;
        let urls = header_urls(&self.activity.serve_urls(), &self.urls);
        let header = header_lines(&urls, uptime_secs);
        let shutdown = match (self.shutdown_message.as_deref(), self.shutdown_done) {
            (None, _) => ShutdownPhase::Serving,
            (Some(message), false) => ShutdownPhase::Waiting(message),
            (Some(message), true) => ShutdownPhase::Done(message),
        };
        let bindings = &self.bindings;
        let view = &mut self.view;
        let browsers = browsers_title(self.browsers);
        let scroll = &mut self.scroll;
        let terminal = &mut self.terminal;
        let mut measured = (self.log_rows, self.sticky);
        let drawn = TERMINAL_GATE.draw_while_held(|| {
            terminal
                .draw(|frame| {
                    // Inset the whole screen so nothing is glued to the terminal edges.
                    const V_MARGIN: u16 = 1;
                    const H_MARGIN: u16 = 2;
                    let area = frame.area();
                    frame.render_widget(Clear, area);
                    let bg = Block::default().style(Style::default().bg(theme.app_bg));
                    frame.render_widget(bg, area);

                    let inner_width = area.width.saturating_sub(2 * H_MARGIN).max(1);
                    let footer = footer_lines(theme, bindings, shutdown, inner_width);
                    let header_rows: u16 = header
                        .iter()
                        .map(|segs| wrapped_row_count(segs, inner_width))
                        .sum();
                    let footer_rows = usize_to_u16_wrapping(footer.len()) + 1;
                    let chunks = Layout::default()
                        .direction(Direction::Vertical)
                        .vertical_margin(V_MARGIN)
                        .horizontal_margin(H_MARGIN)
                        .constraints([
                            Constraint::Length(header_rows),
                            Constraint::Min(3),
                            Constraint::Length(footer_rows),
                        ])
                        .split(area);

                    let header_text: Vec<Line<'_>> =
                        header.iter().map(|s| header_line(s, theme)).collect();
                    let header_para = Paragraph::new(header_text)
                        .alignment(Alignment::Center)
                        // chip-free: the serving screen's header is constant words and URLs.
                        .wrap(Wrap { trim: false })
                        .style(Style::default().bg(theme.app_bg));
                    frame.render_widget(header_para, chunks[0]);

                    measured = draw_log_panel(
                        frame,
                        chunks[1],
                        theme,
                        bindings,
                        view,
                        scroll,
                        PanelTitles {
                            left: "Log",
                            right: browsers,
                        },
                    );

                    let footer_para = Paragraph::new(footer)
                        .alignment(Alignment::Center)
                        .style(Style::default().bg(theme.app_bg));
                    frame.render_widget(footer_para, chunks[2]);
                })
                .map(|_| ())
        });
        if let Some(result) = drawn {
            result?;
            (self.log_rows, self.sticky) = measured;
        }
        Ok(())
    }
}

impl Drop for ServerStatusScreen {
    /// Restore the terminal unconditionally and best-effort; `Drop` cannot
    /// return the error and must not panic during unwinding.
    fn drop(&mut self) {
        restore_terminal();
    }
}

/// Give the terminal back to the shell: leave the alternate screen, show the
/// cursor, leave raw mode. Safe after the first restore; no frame follows it.
pub fn restore_terminal() {
    TERMINAL_GATE.release(|| {
        let _ = execute!(stdout(), terminal::LeaveAlternateScreen, cursor::Show);
        let _ = terminal::disable_raw_mode();
        let _ = stdout().flush();
    });
}

/// What one turn of the quit's shutdown wait made of the events it found.
#[derive(Debug, Default, Clone, PartialEq, Eq)]
struct ShutdownTurn {
    /// The quit key: stop waiting and quit now.
    force: bool,
    /// The terminal was resized: draw the viewer again.
    redraw: bool,
    /// The log's scroll keys, in the order pressed: reading back through the
    /// log works while the quit waits, exactly as before it.
    scrolls: Vec<Action>,
}

/// Fold the events waiting for a shutdown turn; the return keys mean "back to
/// dux", which a quit under way has no use for, so they are ignored.
fn shutdown_turn(
    events: impl Iterator<Item = std::io::Result<Event>>,
    bindings: &RuntimeBindings,
) -> ShutdownTurn {
    let mut turn = ShutdownTurn::default();
    for event in events {
        match event {
            Ok(Event::Key(key)) => match screen_key(key, bindings) {
                Some(ScreenKey::Exit(ExitKind::QuitProcess)) => turn.force = true,
                Some(ScreenKey::Scroll(action)) => turn.scrolls.push(action),
                Some(ScreenKey::Exit(ExitKind::ReturnToTui)) | None => {}
            },
            Ok(Event::Resize(_, _)) => turn.redraw = true,
            Ok(_) => {}
            Err(_) => break,
        }
    }
    turn
}

/// The status screen's reader of its terminal: it starts with what the windowed
/// interface left unread and leaves what it does not read for the interface after it.
#[derive(Debug)]
pub(crate) struct ScreenKeys {
    input: crate::terminal_input::TerminalInput,
    resized: Arc<AtomicBool>,
    resize_sig_id: Option<signal_hook::SigId>,
}

impl ScreenKeys {
    fn new() -> Self {
        let mut keys = Self::unwatched();
        // Without it the screen redraws on its next uptime second.
        keys.resize_sig_id =
            signal_hook::flag::register(signal_hook::consts::SIGWINCH, Arc::clone(&keys.resized))
                .ok();
        keys
    }

    /// A reader that notices no resize.
    pub(crate) fn unwatched() -> Self {
        Self {
            input: crate::terminal_input::take_from_last_surface(),
            resized: Arc::new(AtomicBool::new(false)),
            resize_sig_id: None,
        }
    }

    /// The next event of the bytes waiting, decoded as crossterm decodes them,
    /// reading one more chunk from `terminal` when they run out; `None` when none is ready.
    fn next_event(&mut self, terminal: BorrowedFd<'_>) -> Option<std::io::Result<Event>> {
        loop {
            if let Some(event) = self.input.next_event() {
                return Some(Ok(event));
            }
            match read_ready_chunk(terminal, &mut self.input) {
                Ok(true) => {}
                Ok(false) => return None,
                Err(err) => return Some(Err(err)),
            }
        }
    }

    /// Whether the window was resized since the last ask.
    fn take_resized(&self) -> bool {
        self.resized.swap(false, Ordering::Relaxed)
    }
}

impl Drop for ScreenKeys {
    fn drop(&mut self) {
        if let Some(id) = self.resize_sig_id.take() {
            signal_hook::low_level::unregister(id);
        }
        crate::terminal_input::leave_for_next_surface(&self.input.take_bytes());
    }
}

/// Add one chunk `terminal` has ready to `input`, without waiting. Whether
/// there was one; a terminal the wait cannot watch is an error, unread.
fn read_ready_chunk(
    terminal: BorrowedFd<'_>,
    input: &mut crate::terminal_input::TerminalInput,
) -> std::io::Result<bool> {
    use crate::terminal_input::{Readiness, wait_readable};

    let zero = rustix::time::Timespec {
        tv_sec: 0,
        tv_nsec: 0,
    };
    match crate::io_retry::retry_on_interrupt_errno(|| wait_readable([terminal], &zero))? {
        [Readiness::Waiting] => return Ok(false),
        [Readiness::Unwatchable] => return Err(rustix::io::Errno::BADF.into()),
        [Readiness::Ready] => {}
    }
    let mut buf = [0u8; crate::terminal_input::READ_SIZE];
    let n = crate::io_retry::retry_on_interrupt_errno(|| rustix::io::read(terminal, &mut buf))?;
    input.push_read(&buf[..n]);
    Ok(n > 0)
}

/// Act on the keys waiting on `terminal` until one asks to leave the screen,
/// leaving every byte after it unread; a failed read ends the turn.
pub(crate) fn read_screen_keys(
    keys: &mut ScreenKeys,
    terminal: BorrowedFd<'_>,
    mut on_key: impl FnMut(KeyEvent) -> Option<ExitKind>,
) -> Option<ExitKind> {
    while let Some(Ok(event)) = keys.next_event(terminal) {
        if let Event::Key(key) = event
            && let Some(exit) = on_key(key)
        {
            return Some(exit);
        }
    }
    None
}

/// Clamp the scroll position to what there is, then build the bottom-border note
/// from the position actually drawn; returns the first scrolling row and its note.
fn place_log(
    scroll: &mut LogScroll,
    viewport: usize,
    total: usize,
    end_label: Option<&str>,
    lines_below: impl Fn(usize) -> usize,
) -> (usize, Option<String>) {
    let start = scroll.clamp(viewport, total);
    let end = (start + viewport).min(total);
    scroll.unseen = scroll.unseen.min(lines_below(end));
    (start, scrolled_back_note(scroll, end_label))
}

/// Enter raw mode, the alternate screen and a hidden cursor, undoing the partial
/// setup if anything after raw mode fails.
fn enter_terminal() -> Result<crate::screen_backend::ScreenTerminal> {
    terminal::enable_raw_mode()?;
    if let Err(err) = execute!(stdout(), terminal::EnterAlternateScreen, cursor::Hide) {
        let _ = terminal::disable_raw_mode();
        return Err(err.into());
    }
    match crate::screen_backend::screen_terminal() {
        Ok(terminal) => Ok(terminal),
        Err(err) => {
            let _ = execute!(stdout(), terminal::LeaveAlternateScreen, cursor::Show);
            let _ = terminal::disable_raw_mode();
            Err(err.into())
        }
    }
}

/// The log panel's right-hand title: how many browsers are connected, every
/// tab of one browser profile counted once.
fn browsers_title(browsers: usize) -> String {
    format!(" {} ", dux_core::text::count_of(browsers, "browser"))
}

/// The two titles on a log panel's top border: its name on the left and a
/// count on the right.
struct PanelTitles<'a> {
    left: &'a str,
    right: String,
}

/// Draw the log panel the flip's status screen and the server log viewer share. Returns
/// the scrolling area's height and whether the startup stuck on top, to size a page by.
fn draw_log_panel(
    frame: &mut ratatui::Frame<'_>,
    area: Rect,
    theme: &Theme,
    bindings: &RuntimeBindings,
    view: &mut LogView,
    scroll: &mut LogScroll,
    titles: PanelTitles<'_>,
) -> (usize, bool) {
    let PanelTitles {
        left: title,
        right: right_title,
    } = titles;
    let block = Block::default()
        .borders(Borders::ALL)
        .border_type(BorderType::Rounded)
        .border_style(Style::default().fg(theme.overlay_border))
        .style(Style::default().bg(theme.app_bg))
        .padding(Padding::horizontal(1))
        .title(Line::from(Span::styled(
            format!(" {title} "),
            Style::default()
                .fg(theme.title_focused)
                .add_modifier(Modifier::BOLD),
        )))
        .title(
            Line::from(Span::styled(
                right_title,
                Style::default().fg(theme.provider_label_fg),
            ))
            .right_aligned(),
        );
    let content = block.inner(area);
    view.set_width(usize::from(content.width).max(1), theme);
    let panel_rows = usize::from(content.height);
    let sticky = view.pinned_sticks(panel_rows);
    let pinned_rows = if sticky { view.pinned_rows.len() } else { 0 };
    let viewport = panel_rows.saturating_sub(pinned_rows);
    let total = view.scroll_total(if sticky {
        PinnedRows::Stuck
    } else {
        PinnedRows::Scrolling
    });
    let end_label = bindings
        .labels_reaching(Action::ScrollToBottom, |key| {
            bindings.server_screen_reaches(key)
        })
        .into_iter()
        .next();
    let (start, note) = place_log(scroll, viewport, total, end_label.as_deref(), |end| {
        view.lines_below(
            if sticky {
                PinnedRows::Stuck
            } else {
                PinnedRows::Scrolling
            },
            end,
        )
    });
    let block = match note {
        Some(note) => block.title_bottom(
            Line::from(Span::styled(
                format!(" {note} "),
                Style::default().fg(theme.title_focused),
            ))
            .right_aligned(),
        ),
        None => block,
    };
    frame.render_widget(block, area);
    let pinned_area = Rect {
        height: usize_to_u16_wrapping(pinned_rows),
        ..content
    };
    frame.render_widget(Paragraph::new(view.pinned_rows.clone()), pinned_area);
    let scroll_area = Rect {
        y: content.y + usize_to_u16_wrapping(pinned_rows),
        height: usize_to_u16_wrapping(viewport),
        ..content
    };
    let end = (start + viewport).min(total);
    frame.render_widget(
        Paragraph::new(view.scroll_window(
            if sticky {
                PinnedRows::Stuck
            } else {
                PinnedRows::Scrolling
            },
            start,
            end,
        )),
        scroll_area,
    );
    render_scroll_indicator(frame, area, scroll_area, start, viewport, total, theme);
    (viewport, sticky)
}

/// Rendered display width of a header line in columns.
fn line_render_width(segments: &ScreenLine) -> usize {
    segments.iter().map(|(text, _)| display_width(text)).sum()
}

/// Estimate how many rows a header line occupies once wrapped to `inner_width`.
fn wrapped_row_count(segments: &ScreenLine, inner_width: u16) -> u16 {
    let width = usize::from(inner_width.max(1));
    let chars = line_render_width(segments);
    if chars == 0 {
        return 1;
    }
    usize_to_u16_wrapping(chars.div_ceil(width))
}

/// Map a key to what it does here. The exit keys come from the screen's own
/// `ServerScreen` scope: the key bound to `ServerScreenReturn` goes back to the
/// terminal UI and the key bound to `ServerScreenQuit` quits dux. They are
/// answered before the scroll bindings in the same scope, so the way back is
/// never taken by one of those.
fn screen_key(key: KeyEvent, bindings: &RuntimeBindings) -> Option<ScreenKey> {
    if let Some(exit) = action_for_key(key, bindings) {
        return Some(ScreenKey::Exit(exit));
    }
    if key.kind == KeyEventKind::Release {
        return None;
    }
    match bindings.lookup(&key, BindingScope::ServerScreen) {
        Some(
            action @ (Action::ScrollLineUp
            | Action::ScrollLineDown
            | Action::ScrollPageUp
            | Action::ScrollPageDown
            | Action::ScrollToTop
            | Action::ScrollToBottom),
        ) => Some(ScreenKey::Scroll(action)),
        _ => None,
    }
}

/// What the screen's own bindings make of `key` among its exit actions.
/// Release events are ignored so one press is one action on terminals that
/// report them (kitty protocol).
fn action_for_key(key: KeyEvent, bindings: &RuntimeBindings) -> Option<ExitKind> {
    if key.kind == KeyEventKind::Release {
        return None;
    }
    match bindings.server_screen_exit(&key) {
        Some(Action::ServerScreenReturn) => Some(ExitKind::ReturnToTui),
        Some(Action::ServerScreenQuit) => Some(ExitKind::QuitProcess),
        _ => None,
    }
}

/// The note on the log panel's bottom border while scrolled back: how many lines
/// arrived below and which key follows the log again; `None` while following.
fn scrolled_back_note(scroll: &LogScroll, end_label: Option<&str>) -> Option<String> {
    if scroll.following() {
        return None;
    }
    let head = if scroll.unseen > 0 {
        format!(
            "{} below",
            dux_core::text::count_of(scroll.unseen, "new line")
        )
    } else {
        "Scrolled back".to_string()
    };
    Some(match end_label {
        Some(label) => format!("{head} · {label} for the latest"),
        None => head,
    })
}

/// Format an uptime as `M:SS` or `H:MM:SS` (e.g. `0:05`, `1:00:05`).
fn format_uptime(secs: u64) -> String {
    let hours = secs / 3600;
    let minutes = (secs % 3600) / 60;
    let seconds = secs % 60;
    if hours > 0 {
        format!("{hours}:{minutes:02}:{seconds:02}")
    } else {
        format!("{minutes}:{seconds:02}")
    }
}

/// Build the header content (logo, heading, URLs, uptime); the reachability note
/// is left to the pinned startup banner, as `dux server` prints it.
fn header_lines(urls: &[String], uptime_secs: u64) -> Vec<ScreenLine> {
    let mut lines: Vec<ScreenLine> = Vec::new();

    for logo_line in ASCII_LOGO {
        lines.push(vec![(logo_line.to_string(), Role::Logo)]);
    }

    lines.push(vec![(String::new(), Role::Spacer)]);
    lines.push(vec![("dux server running".to_string(), Role::Heading)]);
    for url in urls {
        lines.push(vec![(url.clone(), Role::Url)]);
    }
    lines.push(vec![(
        format!("up {}", format_uptime(uptime_secs)),
        Role::Muted,
    )]);

    lines
}

/// Where the quit's shutdown stands, as the footer tells it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ShutdownPhase<'a> {
    /// No quit under way.
    Serving,
    /// Waiting for the children to stop; the message says how many.
    Waiting(&'a str),
    /// The wait is over; the message says how it went.
    Done(&'a str),
}

impl<'a> ShutdownPhase<'a> {
    fn message(self) -> Option<&'a str> {
        match self {
            ShutdownPhase::Serving => None,
            ShutdownPhase::Waiting(message) | ShutdownPhase::Done(message) => Some(message),
        }
    }
}

fn footer_lines(
    theme: &Theme,
    bindings: &RuntimeBindings,
    shutdown: ShutdownPhase<'_>,
    width: u16,
) -> Vec<Line<'static>> {
    let row = |hints: &[Hint]| {
        Line::from(fitted_hint_spans(theme, HintTone::Modal, hints, usize::from(width)).spans)
    };
    let first = |action| {
        bindings
            .labels_reaching(action, |key| bindings.server_screen_reaches(key))
            .into_iter()
            .next()
            .unwrap_or_default()
    };
    let mut lines = vec![
        row(&[
            Hint::keys(
                [first(Action::ScrollPageUp), first(Action::ScrollPageDown)],
                "scroll the log",
            ),
            Hint::key(first(Action::ScrollToTop), "oldest"),
            Hint::key(first(Action::ScrollToBottom), "latest"),
        ]),
        row(&[Hint::keys(
            bindings.labels_list_for(Action::ServerScreenReturn),
            "stop the server and return to dux",
        )
        .pinned()]),
        row(&[Hint::keys(
            bindings.labels_list_for(Action::ServerScreenQuit),
            match shutdown {
                ShutdownPhase::Waiting(_) => "stop waiting and quit now",
                ShutdownPhase::Serving | ShutdownPhase::Done(_) => "quit dux entirely",
            },
        )
        .pinned()]),
    ];
    if let Some(message) = shutdown.message() {
        lines.push(Line::from(Span::styled(
            message.to_string(),
            Style::default().fg(theme.provider_label_fg),
        )));
    }
    lines
}

/// Map a header line's `(text, Role)` segments onto themed ratatui spans.
fn header_line<'a>(segments: &'a ScreenLine, theme: &Theme) -> Line<'a> {
    let mut spans: Vec<Span<'a>> = Vec::new();
    for (text, role) in segments {
        let style = match role {
            Role::Logo | Role::Url => Style::default()
                .fg(theme.title_focused)
                .add_modifier(Modifier::BOLD),
            Role::Heading => Style::default()
                .fg(theme.text_fg)
                .add_modifier(Modifier::BOLD),
            Role::Muted => Style::default().fg(theme.provider_label_fg),
            Role::Spacer => Style::default(),
        };
        spans.push(Span::styled(text.as_str(), style));
    }
    Line::from(spans)
}

/// The theme color a tone reads in.
fn tone_color(theme: &Theme, tone: LogTone) -> ratatui::style::Color {
    match tone {
        LogTone::Info => theme.title_focused,
        LogTone::Ok => theme.success_fg,
        LogTone::Warn => theme.warning_fg,
        LogTone::Error => theme.status_error_fg,
    }
}

/// A QR code is dark modules on light (the text `dux server` prints black on
/// white), so the darker of text and background is the ink.
fn qr_style(theme: &Theme) -> Style {
    if theme.background_is_lighter_than_text() {
        Style::default().fg(theme.text_fg).bg(theme.app_bg)
    } else {
        Style::default().fg(theme.app_bg).bg(theme.text_fg)
    }
}

/// The URLs the header lists: the serve's live list once it has published one,
/// and the addresses captured as the flip started until then.
fn header_urls(live: &[String], captured: &[String]) -> Vec<String> {
    if live.is_empty() {
        captured.to_vec()
    } else {
        live.to_vec()
    }
}

/// Draw one server log line from its segments, each segment's text exactly as
/// `dux server` prints it and styled through the theme, but for a marker,
/// which is the one `glyphs` holds for its tone.
fn log_line(line: &LogLine, theme: &Theme, glyphs: &Glyphs) -> Line<'static> {
    let spans: Vec<Span<'static>> = line
        .segments
        .iter()
        .map(|segment| {
            let style = match segment.role {
                LogRole::Timestamp | LogRole::Version => {
                    Style::default().fg(theme.provider_label_fg)
                }
                LogRole::Marker(tone) => Style::default().fg(tone_color(theme, tone)),
                LogRole::Message(tone @ (LogTone::Warn | LogTone::Error)) => {
                    Style::default().fg(tone_color(theme, tone))
                }
                LogRole::Message(_) | LogRole::Plain => Style::default().fg(theme.text_fg),
                LogRole::Name => Style::default()
                    .fg(theme.title_focused)
                    .add_modifier(Modifier::BOLD),
                LogRole::Label | LogRole::Method => Style::default()
                    .fg(theme.text_fg)
                    .add_modifier(Modifier::BOLD),
                LogRole::Url => Style::default().fg(theme.title_focused),
                LogRole::QrCode => qr_style(theme),
                LogRole::Status(code) => Style::default().fg(match code {
                    200..=299 => theme.success_fg,
                    300..=399 => theme.title_focused,
                    400..=499 => theme.warning_fg,
                    500..=599 => theme.status_error_fg,
                    _ => theme.text_fg,
                }),
            };
            let text = match segment.role {
                LogRole::Marker(tone) => log_marker(glyphs, tone).to_string(),
                _ => segment.text.clone(),
            };
            Span::styled(text, style)
        })
        .collect();
    Line::from(spans)
}

/// The theme the screen draws with, in `icons`, so its key hints are the
/// terminal UI's.
fn screen_theme(theme_name: &str, paths: &DuxPaths, icons: crate::theme::IconSet) -> Theme {
    // The status screen has no status line and the TUI already surfaces the
    // same warning, so the fallback warning string is dropped here.
    let (mut theme, _warning) = crate::theme::load_or_fallback(theme_name, paths);
    theme.icons = icons;
    theme
}

/// The log viewer the screen draws, with the glyphs of `icons`.
fn log_view(activity: &ActivityRing, icons: crate::theme::IconSet) -> LogView {
    LogView::new(activity.capacity(), Glyphs::for_config(icons))
}

/// The marker `glyphs` holds for a line of `tone`.
fn log_marker(glyphs: &Glyphs, tone: LogTone) -> &'static str {
    match tone {
        LogTone::Info => glyphs.log_info,
        LogTone::Ok => glyphs.log_ok,
        LogTone::Warn => glyphs.log_warn,
        LogTone::Error => glyphs.log_error,
    }
}

/// Every log line drawn and wrapped to `width`, one entry per screen row; kept
/// for the tests and benchmark that compare against the viewer.
#[cfg(test)]
fn wrapped_log_rows(lines: &[LogLine], theme: &Theme, width: usize) -> Vec<Line<'static>> {
    let drawn: Vec<Line<'static>> = lines
        .iter()
        .map(|line| log_line(line, theme, &Glyphs::PLAIN))
        .collect();
    wrap_styled_lines(&drawn, width)
}

// The server log viewer

/// What a key did to the viewer.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum ServerLogKey {
    /// Close the viewer and go back to the terminal UI.
    Close,
    /// The viewer used the key, or ignored it; nothing behind it sees it.
    Handled,
}

/// The server log, full-screen: drawn and scrolled like the flip's panel, but fed from
/// the file by a thread of its own so the interface never waits on the disk.
pub(crate) struct ServerLogViewer {
    ring: ActivityRing,
    view: LogView,
    scroll: LogScroll,
    log_rows: usize,
    sticky: bool,
    path: std::path::PathBuf,
    stop: std::sync::Arc<std::sync::atomic::AtomicBool>,
}

impl ServerLogViewer {
    /// Open the viewer on `path`, keeping `capacity` lines. Returns at once; the
    /// reader thread fills it in.
    pub(crate) fn open(path: std::path::PathBuf, capacity: usize) -> Self {
        let ring = ActivityRing::new(capacity);
        let stop = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
        let reader_ring = ring.clone();
        let reader_stop = std::sync::Arc::clone(&stop);
        let reader_path = path.clone();
        let last = ring.capacity();
        let spawned = std::thread::Builder::new()
            .name("dux-server-log-viewer".to_string())
            .spawn(move || {
                let (mut follower, first) =
                    dux_core::file_follow::FileFollower::start(reader_path, last);
                for line in first {
                    reader_ring.push(LogLine::plain_text(&line));
                }
                while !reader_stop.load(std::sync::atomic::Ordering::Relaxed) {
                    std::thread::sleep(dux_core::file_follow::FOLLOW_INTERVAL);
                    for line in follower.poll() {
                        reader_ring.push(LogLine::plain_text(&line));
                    }
                }
            });
        if let Err(error) = spawned {
            dux_core::logger::warn(&format!(
                "could not start the server log viewer's reader: {error}"
            ));
        }
        Self {
            view: LogView::new(ring.capacity(), &Glyphs::PLAIN),
            ring,
            scroll: LogScroll::default(),
            log_rows: 0,
            sticky: true,
            path,
            stop,
        }
    }

    /// Bring the view up to date with what the reader has read. Whether anything
    /// on screen changed.
    pub(crate) fn sync(&mut self, theme: &Theme) -> bool {
        let before = self.view.generation;
        let arrived = self.view.sync(&self.ring, theme);
        self.scroll.lines_arrived(arrived.lines, arrived.rows);
        before != self.view.generation
    }

    /// A key while the viewer is open: the screen's exit keys close it, the
    /// scroll bindings scroll it, everything else is ignored.
    pub(crate) fn handle_key(&mut self, key: KeyEvent, bindings: &RuntimeBindings) -> ServerLogKey {
        match screen_key(key, bindings) {
            Some(ScreenKey::Exit(_)) => ServerLogKey::Close,
            Some(ScreenKey::Scroll(action)) => {
                self.scroll_by(action);
                ServerLogKey::Handled
            }
            None => ServerLogKey::Handled,
        }
    }

    /// Scroll by `action`; an action that is not a scroll does nothing.
    pub(crate) fn scroll_by(&mut self, action: Action) {
        let total = self.view.scroll_total(if self.sticky {
            PinnedRows::Stuck
        } else {
            PinnedRows::Scrolling
        });
        let viewport = self.log_rows.max(1);
        match action {
            Action::ScrollLineUp => self.scroll.line_up(viewport, total),
            Action::ScrollLineDown => self.scroll.line_down(),
            Action::ScrollPageUp => self.scroll.page_up(viewport, total),
            Action::ScrollPageDown => self.scroll.page_down(viewport),
            Action::ScrollToTop => self.scroll.top(viewport, total),
            Action::ScrollToBottom => self.scroll.bottom(),
            _ => {}
        }
    }

    /// Draw the viewer over the whole frame.
    pub(crate) fn render(
        &mut self,
        frame: &mut ratatui::Frame<'_>,
        theme: &Theme,
        bindings: &RuntimeBindings,
    ) {
        let area = frame.area();
        frame.render_widget(Clear, area);
        frame.render_widget(
            Block::default().style(Style::default().bg(theme.app_bg)),
            area,
        );
        let inner_width = area.width.saturating_sub(4).max(1);
        let footer = viewer_footer_lines(theme, bindings, inner_width);
        let footer_rows = usize_to_u16_wrapping(footer.len()) + 1;
        let chunks = Layout::default()
            .direction(Direction::Vertical)
            .vertical_margin(1)
            .horizontal_margin(2)
            .constraints([Constraint::Min(3), Constraint::Length(footer_rows)])
            .split(area);
        let shown = self.path.display().to_string();
        (self.log_rows, self.sticky) = draw_log_panel(
            frame,
            chunks[0],
            theme,
            bindings,
            &mut self.view,
            &mut self.scroll,
            PanelTitles {
                left: "Server log",
                right: format!(" {shown} "),
            },
        );
        frame.render_widget(
            Paragraph::new(footer)
                .alignment(Alignment::Center)
                .style(Style::default().bg(theme.app_bg)),
            chunks[1],
        );
    }
}

impl Drop for ServerLogViewer {
    fn drop(&mut self) {
        self.stop.store(true, std::sync::atomic::Ordering::Relaxed);
    }
}

/// The viewer's footer: the scroll keys (read from the bindings) and the keys
/// that close it.
fn viewer_footer_lines(
    theme: &Theme,
    bindings: &RuntimeBindings,
    width: u16,
) -> Vec<Line<'static>> {
    let first = |action| {
        bindings
            .labels_reaching(action, |key| bindings.server_screen_reaches(key))
            .into_iter()
            .next()
            .unwrap_or_default()
    };
    let row = |hints: &[Hint]| {
        Line::from(fitted_hint_spans(theme, HintTone::Modal, hints, usize::from(width)).spans)
    };
    vec![
        row(&[
            Hint::keys(
                [first(Action::ScrollPageUp), first(Action::ScrollPageDown)],
                "scroll the log",
            ),
            Hint::key(first(Action::ScrollToTop), "oldest"),
            Hint::key(first(Action::ScrollToBottom), "latest"),
        ]),
        row(&[Hint::keys(
            bindings.labels_list_for(Action::ServerScreenReturn),
            "close the log",
        )
        .pinned()]),
    ]
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::keybindings::BINDING_DEFS;
    use crossterm::event::{KeyCode, KeyModifiers};

    /// The log panel counts browsers, and reads them from the ring the serve's
    /// connection registry keeps the count in.
    #[test]
    fn the_log_panel_counts_browsers_from_the_ring() {
        let ring = ActivityRing::new(10);
        assert_eq!(browsers_title(ring.browsers()), " 0 browsers ");
        ring.browsers_gauge()
            .store(1, std::sync::atomic::Ordering::Relaxed);
        assert_eq!(browsers_title(ring.browsers()), " 1 browser ");
        assert_eq!(browsers_title(2), " 2 browsers ");
    }

    fn key(code: KeyCode, mods: KeyModifiers) -> KeyEvent {
        KeyEvent::new(code, mods)
    }

    fn bindings() -> RuntimeBindings {
        RuntimeBindings::new(|action| {
            BINDING_DEFS
                .iter()
                .find(|d| d.action == action)
                .map_or_default(|d| d.default_keys.to_vec())
        })
    }

    fn line_text(line: &Line<'_>) -> String {
        line.spans
            .iter()
            .map(|span| span.content.as_ref())
            .collect()
    }

    #[test]
    fn a_qr_code_is_drawn_dark_on_light_in_the_themes_own_colors() {
        let theme = Theme::default_dark();
        let lines = dux_core::serve_log::qr_lines(
            "12:00:00",
            &["http://100.101.102.103:3890".to_string()],
            120,
        );
        let row = lines
            .iter()
            .find(|line| line.text().contains('█'))
            .expect("a row with modules on it");
        let drawn = log_line(row, &theme, &Glyphs::PLAIN);
        let code = drawn
            .spans
            .iter()
            .find(|span| span.content.contains('█') || span.content.contains('▀'))
            .expect("a code row");
        // The dark theme's background is the darker of its two colors, so it
        // is the ink and the text color is the paper.
        assert_eq!(code.style.fg, Some(theme.app_bg));
        assert_eq!(code.style.bg, Some(theme.text_fg));
        assert_eq!(
            line_text(&drawn),
            row.text(),
            "the same characters dux server prints in color"
        );
    }

    #[test]
    fn the_header_lists_the_live_urls_once_the_serve_has_published_them() {
        let captured = vec!["http://127.0.0.1:3890".to_string()];
        assert_eq!(header_urls(&[], &captured), captured, "nothing live yet");
        let live = vec![
            "http://127.0.0.1:3890".to_string(),
            "http://100.101.102.103:3890".to_string(),
            "https://demo-box.example-tailnet.ts.net".to_string(),
        ];
        assert_eq!(header_urls(&live, &captured), live);
    }

    /// `q` is one of the keys this screen answers with going back, so with the
    /// default bindings it returns to dux rather than quitting it.
    #[test]
    fn q_returns_to_the_terminal_ui() {
        assert_eq!(
            screen_key(key(KeyCode::Char('q'), KeyModifiers::NONE), &bindings()),
            Some(ScreenKey::Exit(ExitKind::ReturnToTui))
        );
    }

    /// The binding is the lowercase key this screen answers with going back, so
    /// the shifted spelling is not an exit key here either.
    #[test]
    fn an_unbound_shifted_q_is_ignored() {
        assert_eq!(
            screen_key(key(KeyCode::Char('Q'), KeyModifiers::SHIFT), &bindings()),
            None
        );
    }

    #[test]
    fn esc_returns_to_tui() {
        assert_eq!(
            screen_key(key(KeyCode::Esc, KeyModifiers::NONE), &bindings()),
            Some(ScreenKey::Exit(ExitKind::ReturnToTui))
        );
    }

    #[test]
    fn ctrl_c_quits_process() {
        assert_eq!(
            screen_key(key(KeyCode::Char('c'), KeyModifiers::CONTROL), &bindings()),
            Some(ScreenKey::Exit(ExitKind::QuitProcess))
        );
    }

    #[test]
    fn plain_c_is_ignored() {
        assert!(screen_key(key(KeyCode::Char('c'), KeyModifiers::NONE), &bindings()).is_none());
    }

    #[test]
    fn key_release_is_ignored() {
        let mut ev = key(KeyCode::Char('q'), KeyModifiers::NONE);
        ev.kind = KeyEventKind::Release;
        assert!(screen_key(ev, &bindings()).is_none());
    }

    /// The exit keys are the ones the screen's own bindings hold: a rebound
    /// quit quits here too, and a rebound return goes back, while the keys they
    /// left behind stop exiting.
    #[test]
    fn the_exit_keys_are_the_ones_the_bindings_hold() {
        let mut keys = KeysConfig::default();
        keys.bindings
            .insert("server_screen_quit".to_string(), vec!["ctrl-q".to_string()]);
        keys.bindings.insert(
            "server_screen_return".to_string(),
            vec!["ctrl-r".to_string()],
        );
        let b = RuntimeBindings::from_keys_config(&keys);
        assert_eq!(
            screen_key(key(KeyCode::Char('q'), KeyModifiers::CONTROL), &b),
            Some(ScreenKey::Exit(ExitKind::QuitProcess)),
            "the rebound quit key quits the process"
        );
        assert_eq!(
            screen_key(key(KeyCode::Char('r'), KeyModifiers::CONTROL), &b),
            Some(ScreenKey::Exit(ExitKind::ReturnToTui)),
            "the rebound return key goes back"
        );
        for code in [
            KeyCode::Esc,
            KeyCode::Char('q'),
            KeyCode::Char('Q'),
            KeyCode::Char('c'),
        ] {
            let exits = matches!(
                screen_key(key(code, KeyModifiers::NONE), &b),
                Some(ScreenKey::Exit(_))
            );
            assert!(!exits, "{code:?} is no longer bound to an exit here");
        }
        assert!(
            !matches!(
                screen_key(key(KeyCode::Char('c'), KeyModifiers::CONTROL), &b),
                Some(ScreenKey::Exit(_))
            ),
            "Ctrl-c was rebound away from the quit key"
        );
        // The footer names the keys this file binds, not the ones they replaced.
        let lines = footer_lines(&Theme::default_dark(), &b, ShutdownPhase::Serving, 100);
        assert_eq!(
            line_text(&lines[1]),
            "<Ctrl-r> stop the server and return to dux"
        );
        assert_eq!(line_text(&lines[2]), "<Ctrl-q> quit dux entirely");
    }

    #[test]
    fn the_scroll_keys_come_from_the_bindings() {
        let b = bindings();
        let press = |code| screen_key(key(code, KeyModifiers::NONE), &b);
        assert_eq!(
            press(KeyCode::PageUp),
            Some(ScreenKey::Scroll(Action::ScrollPageUp))
        );
        assert_eq!(
            press(KeyCode::PageDown),
            Some(ScreenKey::Scroll(Action::ScrollPageDown))
        );
        assert_eq!(
            press(KeyCode::Home),
            Some(ScreenKey::Scroll(Action::ScrollToTop))
        );
        assert_eq!(
            press(KeyCode::End),
            Some(ScreenKey::Scroll(Action::ScrollToBottom))
        );
        assert_eq!(press(KeyCode::Char('x')), None);
    }

    /// `q` is bound to "jump to latest" in this scope too, but it is one of the
    /// keys the screen answers with going back first, so it returns rather than
    /// scrolling.
    #[test]
    fn q_returns_even_though_a_scroll_action_is_bound_to_it() {
        assert_eq!(
            screen_key(key(KeyCode::Char('q'), KeyModifiers::NONE), &bindings()),
            Some(ScreenKey::Exit(ExitKind::ReturnToTui))
        );
    }

    /// The log is a non-interactive view, so the line-scroll keys scroll it
    /// unconditionally.
    #[test]
    fn the_line_scroll_keys_scroll_the_log() {
        let b = bindings();
        let press = |code| screen_key(key(code, KeyModifiers::NONE), &b);
        assert_eq!(
            press(KeyCode::Up),
            Some(ScreenKey::Scroll(Action::ScrollLineUp))
        );
        assert_eq!(
            press(KeyCode::Down),
            Some(ScreenKey::Scroll(Action::ScrollLineDown))
        );
    }

    #[test]
    fn a_rebound_page_key_scrolls_here_too() {
        let mut keys = KeysConfig::default();
        keys.bindings
            .insert("scroll_page_up".to_string(), vec!["ctrl-u".to_string()]);
        let b = RuntimeBindings::from_keys_config(&keys);
        assert_eq!(
            screen_key(key(KeyCode::Char('u'), KeyModifiers::CONTROL), &b),
            Some(ScreenKey::Scroll(Action::ScrollPageUp))
        );
        assert_eq!(
            screen_key(key(KeyCode::PageUp, KeyModifiers::NONE), &b),
            None
        );
    }

    // ── The scroll position ────────────────────────────────────────────────

    #[test]
    fn following_moves_with_new_lines() {
        let mut scroll = LogScroll::default();
        scroll.lines_arrived(3, 4);
        assert!(scroll.following());
        assert_eq!(scroll.clamp(10, 40), 30, "the window is the newest rows");
    }

    /// Scrolled back, a line arriving must not yank the view: the same rows stay
    /// on screen, and the panel counts what arrived.
    #[test]
    fn scrolled_back_the_view_holds_still_and_counts_what_arrived() {
        let mut scroll = LogScroll::default();
        scroll.page_up(10, 40);
        let before = scroll.clamp(10, 40);
        assert_eq!(before, 21, "one page up, keeping a row of overlap");
        // Two lines arrive, taking three rows.
        scroll.lines_arrived(2, 3);
        assert_eq!(scroll.clamp(10, 43), before, "the window did not move");
        assert_eq!(scroll.unseen, 2);
        assert_eq!(
            scrolled_back_note(&scroll, Some("End")).as_deref(),
            Some("2 new lines below · End for the latest")
        );
    }

    #[test]
    fn the_latest_key_follows_again_and_clears_the_count() {
        let mut scroll = LogScroll::default();
        scroll.page_up(10, 40);
        scroll.lines_arrived(1, 1);
        scroll.bottom();
        assert!(scroll.following());
        assert_eq!(scroll.unseen, 0);
        assert_eq!(scrolled_back_note(&scroll, Some("End")), None);
    }

    #[test]
    fn paging_down_to_the_bottom_follows_again() {
        let mut scroll = LogScroll::default();
        scroll.page_up(10, 40);
        scroll.lines_arrived(1, 1);
        scroll.page_down(10);
        scroll.page_down(10);
        assert!(scroll.following());
        assert_eq!(scroll.unseen, 0);
    }

    #[test]
    fn the_oldest_key_reaches_the_first_row_and_no_further() {
        let mut scroll = LogScroll::default();
        scroll.top(10, 40);
        assert_eq!(scroll.clamp(10, 40), 0);
        scroll.page_up(10, 40);
        assert_eq!(scroll.clamp(10, 40), 0, "nothing above the oldest row");
        assert_eq!(
            scrolled_back_note(&scroll, Some("End")).as_deref(),
            Some("Scrolled back · End for the latest")
        );
    }

    #[test]
    fn a_log_shorter_than_the_view_cannot_scroll() {
        let mut scroll = LogScroll::default();
        scroll.page_up(10, 4);
        assert!(scroll.following());
        assert_eq!(scroll.clamp(10, 4), 0);
    }

    // ── The incremental view ───────────────────────────────────────────────

    /// The viewer's footer names the keys that close the log here, read from
    /// the bindings: the screen's own return key, never the key that quits dux.
    #[test]
    fn the_viewer_footer_names_the_keys_that_close_it() {
        let theme = Theme::default_dark();
        let lines = viewer_footer_lines(&theme, &bindings(), 100);
        assert_eq!(line_text(&lines[1]), "<q>/<Esc> close the log");

        let mut keys = KeysConfig::default();
        keys.bindings.insert(
            "server_screen_return".to_string(),
            vec!["ctrl-r".to_string()],
        );
        let rebound = RuntimeBindings::from_keys_config(&keys);
        let lines = viewer_footer_lines(&theme, &rebound, 100);
        assert_eq!(line_text(&lines[1]), "<Ctrl-r> close the log");
    }

    /// Every key the viewer's footer names closes the log when it is pressed
    /// there, with the default bindings and after one is rebound, and a key the
    /// rebinding took away no longer closes it.
    #[test]
    fn every_key_the_viewer_footer_names_closes_the_log() {
        let theme = Theme::default_dark();
        let dir = tempfile::tempdir().unwrap();
        let mut viewer = ServerLogViewer::open(dir.path().join("server.log"), 10);
        let b = bindings();
        let default_keys = BINDING_DEFS
            .iter()
            .find(|def| def.action == Action::ServerScreenReturn)
            .map_or_default(|def| def.default_keys.to_vec());
        let footer = line_text(&viewer_footer_lines(&theme, &b, 100)[1]);
        for (combination, label) in default_keys
            .iter()
            .zip(b.labels_list_for(Action::ServerScreenReturn))
        {
            assert!(
                footer.contains(&label),
                "the footer must name the key labelled {label}: {footer}"
            );
            let event: KeyEvent = (*combination).into();
            assert_eq!(
                viewer.handle_key(event, &b),
                ServerLogKey::Close,
                "{label} must close the log where the footer names it"
            );
        }

        let mut keys = KeysConfig::default();
        keys.bindings.insert(
            "server_screen_return".to_string(),
            vec!["ctrl-r".to_string()],
        );
        let rebound = RuntimeBindings::from_keys_config(&keys);
        let footer = line_text(&viewer_footer_lines(&theme, &rebound, 100)[1]);
        assert!(
            footer.contains("Ctrl-r"),
            "the footer must name the rebound key: {footer}"
        );
        assert_eq!(
            viewer.handle_key(key(KeyCode::Char('r'), KeyModifiers::CONTROL), &rebound),
            ServerLogKey::Close,
            "the rebound key must close the log"
        );
        for combination in &default_keys {
            let event: KeyEvent = (*combination).into();
            assert_eq!(
                viewer.handle_key(event, &rebound),
                ServerLogKey::Handled,
                "{event:?} closed the log after the return key was rebound away from it"
            );
        }
    }

    /// The viewer closes on the flip's own close keys and scrolls on the same
    /// bindings, and no other key does anything.
    #[test]
    fn the_viewer_closes_on_q_and_esc_and_ignores_other_keys() {
        let dir = tempfile::tempdir().unwrap();
        let mut viewer = ServerLogViewer::open(dir.path().join("server.log"), 10);
        let b = bindings();
        let plain = |code| key(code, KeyModifiers::NONE);
        assert_eq!(
            viewer.handle_key(plain(KeyCode::Char('x')), &b),
            ServerLogKey::Handled
        );
        assert_eq!(
            viewer.handle_key(plain(KeyCode::Esc), &b),
            ServerLogKey::Close
        );
        assert_eq!(
            viewer.handle_key(plain(KeyCode::Char('q')), &b),
            ServerLogKey::Close
        );
    }

    fn event(msg: &str) -> LogLine {
        LogLine::event("12:00:00", LogTone::Info, msg)
    }

    fn row_texts(view: &LogView, pinned: PinnedRows) -> Vec<String> {
        let total = view.scroll_total(pinned);
        view.scroll_window(pinned, 0, total)
            .iter()
            .map(line_text)
            .collect()
    }

    /// A busy server must cost the viewer per new line, not per buffered line:
    /// a sync wraps only what arrived.
    #[test]
    fn a_sync_wraps_only_the_lines_that_arrived() {
        let theme = Theme::default_dark();
        let ring = ActivityRing::new(100);
        let mut view = LogView::new(ring.capacity(), &Glyphs::PLAIN);
        view.set_width(40, &theme);
        for n in 0..50 {
            ring.push(event(&format!("line {n}")));
        }
        view.sync(&ring, &theme);
        let before = view.wrapped;
        ring.push(event(&"long ".repeat(20)));
        let arrived = view.sync(&ring, &theme);
        assert_eq!(view.wrapped - before, 1, "only the new line was wrapped");
        assert_eq!(arrived.lines, 1);
        assert!(arrived.rows > 1, "the long line wrapped to several rows");
        assert_eq!(view.rows.len(), 50 + arrived.rows);
        // Nothing new, nothing done.
        let before = view.wrapped;
        assert_eq!(view.sync(&ring, &theme), Arrived::default());
        assert_eq!(view.wrapped, before);
    }

    #[test]
    fn a_line_leaving_the_buffer_takes_its_rows_with_it() {
        let theme = Theme::default_dark();
        let ring = ActivityRing::new(3);
        let mut view = LogView::new(ring.capacity(), &Glyphs::PLAIN);
        view.set_width(80, &theme);
        for n in 0..5 {
            ring.push(event(&format!("line {n}")));
            view.sync(&ring, &theme);
        }
        assert_eq!(
            row_texts(&view, PinnedRows::Stuck),
            vec![
                "12:00:00 \u{279c} line 2".to_string(),
                "12:00:00 \u{279c} line 3".to_string(),
                "12:00:00 \u{279c} line 4".to_string(),
            ]
        );
    }

    #[test]
    fn a_new_width_wraps_everything_again() {
        let theme = Theme::default_dark();
        let ring = ActivityRing::new(10);
        let mut view = LogView::new(ring.capacity(), &Glyphs::PLAIN);
        view.set_width(200, &theme);
        ring.push(event(&"word ".repeat(30)));
        view.sync(&ring, &theme);
        assert_eq!(view.rows.len(), 1);
        view.set_width(30, &theme);
        assert!(view.rows.len() > 1);
    }

    /// The startup (its warnings and the banner with the reachability note)
    /// sits on top of the log and is never evicted, however much follows.
    #[test]
    fn the_pinned_startup_stays_on_top_of_a_full_buffer() {
        let theme = Theme::default_dark();
        let ring = ActivityRing::new(2);
        let mut view = LogView::new(ring.capacity(), &Glyphs::PLAIN);
        view.set_width(80, &theme);
        ring.pin_startup(vec![event("banner")]);
        for n in 0..10 {
            ring.push(event(&format!("line {n}")));
            view.sync(&ring, &theme);
        }
        assert!(view.pinned_sticks(20));
        assert_eq!(
            view.pinned_rows.iter().map(line_text).collect::<Vec<_>>(),
            vec!["12:00:00 \u{279c} banner".to_string()]
        );
        assert_eq!(
            row_texts(&view, PinnedRows::Stuck).len(),
            2,
            "the bounded part scrolls"
        );
        // A panel too short to hold it on top scrolls it with the log instead,
        // so nothing of it is cut off.
        assert!(!view.pinned_sticks(1));
        assert_eq!(
            row_texts(&view, PinnedRows::Scrolling)[0],
            "12:00:00 \u{279c} banner"
        );
    }

    /// The note on the border describes the position actually drawn: decided
    /// after the clamp, so a log that shrank under a scrolled-back view does not
    /// say "scrolled back" over a view that is following.
    #[test]
    fn the_note_is_decided_after_the_clamp() {
        let mut scroll = LogScroll::default();
        scroll.page_up(10, 40);
        assert!(!scroll.following());
        // The log is now shorter than the view.
        let (start, note) = place_log(&mut scroll, 10, 4, Some("End"), |_| 0);
        assert_eq!(start, 0);
        assert_eq!(note, None);
    }

    /// The count of new lines never claims more than are actually below the
    /// view: a full buffer drops lines, so many more can have arrived than are
    /// still there to scroll to.
    #[test]
    fn the_new_lines_count_is_capped_at_what_is_below() {
        let mut scroll = LogScroll::default();
        scroll.page_up(10, 40);
        scroll.lines_arrived(50, 50);
        let (_, note) = place_log(&mut scroll, 10, 40, Some("End"), |_| 3);
        assert_eq!(
            note.as_deref(),
            Some("3 new lines below · End for the latest")
        );
    }

    #[test]
    fn a_line_key_moves_one_row() {
        let mut scroll = LogScroll::default();
        scroll.line_up(10, 40);
        assert_eq!(scroll.clamp(10, 40), 29);
        scroll.line_down();
        assert!(scroll.following());
    }

    // ── The terminal gate ──────────────────────────────────────────────────

    #[test]
    fn no_frame_is_drawn_after_the_terminal_is_handed_back() {
        let gate = TerminalGate::new();
        gate.hold();
        assert_eq!(gate.draw_while_held(|| 1), Some(1));
        let mut restored = 0;
        gate.release(|| restored += 1);
        gate.release(|| restored += 1);
        assert_eq!(restored, 1, "the terminal is restored once");
        assert_eq!(gate.draw_while_held(|| 1), None, "and nothing draws after");
    }

    /// What a turn of the shutdown wait makes of the events waiting for it: a
    /// quit key forces the quit, a resize redraws the viewer (it is not
    /// swallowed), and a read that fails ends the turn rather than spinning.
    #[test]
    fn a_shutdown_turn_forces_on_the_quit_key_and_redraws_on_resize() {
        let ctrl_c = Event::Key(key(KeyCode::Char('c'), KeyModifiers::CONTROL));
        let esc = Event::Key(key(KeyCode::Esc, KeyModifiers::NONE));
        let b = bindings();
        let turn = |events: Vec<std::io::Result<Event>>| shutdown_turn(events.into_iter(), &b);
        assert_eq!(
            turn(vec![Ok(Event::Resize(80, 24))]),
            ShutdownTurn {
                redraw: true,
                ..ShutdownTurn::default()
            }
        );
        // The key that goes back means "back to dux", which a quit under way
        // has no use for.
        assert_eq!(
            turn(vec![Ok(esc), Ok(ctrl_c.clone())]),
            ShutdownTurn {
                force: true,
                ..ShutdownTurn::default()
            }
        );
        // A failed read ends the turn: what came after it waits for the next.
        assert_eq!(
            turn(vec![Err(std::io::Error::other("tty gone")), Ok(ctrl_c)]),
            ShutdownTurn::default()
        );
    }

    /// The log still scrolls while the quit waits: someone reading back through
    /// it to see what happened keeps their keys.
    #[test]
    fn the_log_scrolls_during_the_shutdown_wait() {
        let b = bindings();
        let page_up = Event::Key(key(KeyCode::PageUp, KeyModifiers::NONE));
        let end = Event::Key(key(KeyCode::End, KeyModifiers::NONE));
        let turn = shutdown_turn(vec![Ok(page_up), Ok(end)].into_iter(), &b);
        assert_eq!(
            turn.scrolls,
            vec![Action::ScrollPageUp, Action::ScrollToBottom]
        );
        assert!(!turn.force);
    }

    /// Once the wait is over (the result is in), the quit key has nothing left
    /// to stop waiting for, so the footer stops offering that.
    #[test]
    fn the_footer_drops_the_stop_waiting_hint_once_the_wait_ends() {
        let theme = Theme::default_dark();
        let lines = footer_lines(
            &theme,
            &bindings(),
            ShutdownPhase::Done("All 1 agent exited."),
            100,
        );
        assert_eq!(line_text(&lines[2]), "<Ctrl-c> quit dux entirely");
        assert_eq!(line_text(&lines[3]), "All 1 agent exited.");
    }

    #[test]
    fn during_the_shutdown_the_footer_says_the_quit_key_stops_the_wait() {
        let theme = Theme::default_dark();
        let lines = footer_lines(
            &theme,
            &bindings(),
            ShutdownPhase::Waiting("Requesting 1 agent"),
            100,
        );
        assert_eq!(line_text(&lines[2]), "<Ctrl-c> stop waiting and quit now");
    }

    /// Measures one frame's log work (sync a new line, cut the visible window)
    /// against the old per-frame approach (copy the whole buffer, wrap every
    /// line). Run with `--ignored --nocapture`.
    #[test]
    #[ignore = "a benchmark that prints timings; run it with --ignored --nocapture"]
    fn bench_log_frame() {
        let theme = Theme::default_dark();
        let frames = 50;
        let viewport = 30;
        let width = 110;
        for size in [2000usize, dux_core::config::LOG_VIEWER_LINES_MAX] {
            let line = |n: usize| {
                LogLine::access(
                    "12:00:00",
                    "GET",
                    &format!("/api/v1/sessions/s{n}/changes"),
                    200,
                    3,
                )
            };
            let mut old_runs = Vec::new();
            let mut new_runs = Vec::new();
            for _ in 0..5 {
                let ring = ActivityRing::new(size);
                for n in 0..size {
                    ring.push(line(n));
                }
                // The old frame: snapshot everything and wrap every line.
                let started = Instant::now();
                for n in 0..frames {
                    ring.push(line(n));
                    let snapshot = ring.snapshot();
                    let rows = wrapped_log_rows(&snapshot.lines, &theme, width);
                    let start = rows.len().saturating_sub(viewport);
                    std::hint::black_box(rows[start..].to_vec());
                }
                old_runs.push(
                    started.elapsed().as_secs_f64() * 1000.0
                        / f64::from(u32::try_from(frames).expect("50 frames fit in a u32")),
                );

                let mut view = LogView::new(ring.capacity(), &Glyphs::PLAIN);
                view.set_width(width, &theme);
                view.sync(&ring, &theme);
                let started = Instant::now();
                for n in 0..frames {
                    ring.push(line(n));
                    view.sync(&ring, &theme);
                    let total = view.scroll_total(PinnedRows::Stuck);
                    let start = total.saturating_sub(viewport);
                    std::hint::black_box(view.scroll_window(PinnedRows::Stuck, start, total));
                }
                new_runs.push(
                    started.elapsed().as_secs_f64() * 1000.0
                        / f64::from(u32::try_from(frames).expect("50 frames fit in a u32")),
                );
            }
            let summary = |runs: &mut Vec<f64>| {
                runs.sort_by(|a, b| a.partial_cmp(b).unwrap());
                format!(
                    "median {:.3} ms, worst {:.3} ms",
                    runs[runs.len() / 2],
                    runs[runs.len() - 1]
                )
            };
            eprintln!(
                "{size} lines: before {} | after {}",
                summary(&mut old_runs),
                summary(&mut new_runs)
            );
        }
    }

    // ── Drawing a log line ─────────────────────────────────────────────────

    /// The viewer draws a line's text exactly as `dux server` prints it (its
    /// rich spelling), and its tone reads in the glyph as well as the color.
    #[test]
    fn a_log_line_is_drawn_word_for_word_with_its_glyph() {
        let theme = Theme::default_dark();
        let line = LogLine::event("12:00:00", LogTone::Warn, "the Tailscale leg stopped");
        let drawn = log_line(&line, &theme, &Glyphs::PLAIN);
        assert_eq!(line_text(&drawn), line.text());
        let marker = drawn
            .spans
            .iter()
            .find(|s| s.content == LogTone::Warn.glyph())
            .expect("the warning glyph is drawn");
        assert_eq!(marker.style.fg, Some(theme.warning_fg));
        let stamp = &drawn.spans[0];
        assert_eq!(stamp.content, "12:00:00");
        assert_eq!(stamp.style.fg, Some(theme.provider_label_fg));
    }

    /// Each tone's marker on the screen is the glyph set's: the plain set's is
    /// the glyph `dux server` prints, so the plain screen reads word for word
    /// as the console, and the Nerd set swaps in its icon while the line's
    /// text, which stdout and the log file print, keeps its own glyph.
    #[test]
    fn a_line_s_marker_is_the_glyph_set_s_and_only_on_the_screen() {
        let theme = Theme::default_dark();
        for (tone, nerd) in [
            (LogTone::Info, "\u{F061}"),
            (LogTone::Ok, "\u{F00C}"),
            (LogTone::Warn, "\u{F071}"),
            (LogTone::Error, "\u{F467}"),
        ] {
            let line = LogLine::event("12:00:00", tone, "message");
            assert_eq!(
                line_text(&log_line(&line, &theme, &Glyphs::PLAIN)),
                line.text()
            );
            let drawn = log_line(&line, &theme, &Glyphs::NERD);
            assert_eq!(
                line_text(&drawn),
                line.text().replacen(tone.glyph(), nerd, 1),
                "{tone:?}"
            );
            assert!(line.text().contains(tone.glyph()), "{tone:?}");
        }
    }

    /// The screen's log panel, drawn the way the status screen draws it, shows
    /// the Nerd markers when the option is on and the plain ones when it is off.
    #[test]
    fn the_screen_s_log_panel_draws_its_markers_by_the_option() {
        let theme = Theme::default_dark();
        let bindings = RuntimeBindings::from_keys_config(&KeysConfig::default());
        for (nerd_font_icons, markers) in [
            (true, ["\u{F061}", "\u{F00C}", "\u{F071}", "\u{F467}"]),
            (false, ["\u{279c}", "\u{2713}", "\u{26a0}", "\u{2717}"]),
        ] {
            let ring = ActivityRing::new(10);
            for tone in [LogTone::Info, LogTone::Ok, LogTone::Warn, LogTone::Error] {
                ring.push(LogLine::event("12:00:00", tone, "message"));
            }
            let ui = dux_core::config::UiConfig {
                nerd_font_icons,
                ..dux_core::config::UiConfig::default()
            };
            let mut view = log_view(&ring, crate::theme::IconSet::from_ui(&ui));
            view.sync(&ring, &theme);
            let mut scroll = LogScroll::default();
            let mut terminal =
                ratatui::Terminal::new(ratatui::backend::TestBackend::new(40, 8)).unwrap();
            terminal
                .draw(|frame| {
                    draw_log_panel(
                        frame,
                        frame.area(),
                        &theme,
                        &bindings,
                        &mut view,
                        &mut scroll,
                        PanelTitles {
                            left: "Log",
                            right: String::new(),
                        },
                    );
                })
                .unwrap();
            let rows: Vec<String> = terminal
                .backend()
                .buffer()
                .content()
                .chunks(40)
                .map(|row| row.iter().map(ratatui::buffer::Cell::symbol).collect())
                .collect();
            for marker in markers {
                assert!(
                    rows.iter().any(|row| row.contains(marker)),
                    "option {nerd_font_icons}: {marker:?} missing from {rows:?}"
                );
            }
            let other = if nerd_font_icons {
                [
                    Glyphs::PLAIN.log_info,
                    Glyphs::PLAIN.log_ok,
                    Glyphs::PLAIN.log_warn,
                    Glyphs::PLAIN.log_error,
                ]
            } else {
                [
                    Glyphs::NERD.log_info,
                    Glyphs::NERD.log_ok,
                    Glyphs::NERD.log_warn,
                    Glyphs::NERD.log_error,
                ]
            };
            for marker in other {
                assert!(
                    !rows.iter().any(|row| row.contains(marker)),
                    "option {nerd_font_icons}: the other set's {marker:?} is drawn in {rows:?}"
                );
            }
        }
    }

    #[test]
    fn an_ok_line_reads_in_the_themes_success_color() {
        let theme = Theme::default_dark();
        let drawn = log_line(
            &LogLine::event("t", LogTone::Ok, "fine"),
            &theme,
            &Glyphs::PLAIN,
        );
        let marker = drawn
            .spans
            .iter()
            .find(|s| s.content == LogTone::Ok.glyph())
            .unwrap();
        assert_eq!(marker.style.fg, Some(theme.success_fg));
    }

    #[test]
    fn an_access_line_colors_its_status_by_class_through_the_theme() {
        let theme = Theme::default_dark();
        for (code, color) in [
            (200, theme.success_fg),
            (304, theme.title_focused),
            (404, theme.warning_fg),
            (502, theme.status_error_fg),
        ] {
            let line = LogLine::access("12:00:00", "GET", "/x", code, 1);
            let drawn = log_line(&line, &theme, &Glyphs::PLAIN);
            assert_eq!(line_text(&drawn), line.text());
            let status = drawn
                .spans
                .iter()
                .find(|s| s.content == code.to_string())
                .unwrap();
            assert_eq!(status.style.fg, Some(color));
        }
    }

    /// A banner warning is longer than any terminal; the viewer wraps it rather
    /// than cutting it off, so every word of it is on screen.
    #[test]
    fn a_long_line_wraps_instead_of_being_cut() {
        let theme = Theme::default_dark();
        let words = "word ".repeat(30);
        let line = LogLine::event("12:00:00", LogTone::Warn, words.trim_end());
        let rows = wrapped_log_rows(std::slice::from_ref(&line), &theme, 40);
        assert!(rows.len() > 1);
        let rejoined: String = rows.iter().map(line_text).collect::<Vec<_>>().join(" ");
        assert_eq!(
            rejoined.split_whitespace().count(),
            line.text().split_whitespace().count()
        );
    }

    // ── Header and footer ──────────────────────────────────────────────────

    fn one(url: &str) -> Vec<String> {
        vec![url.to_string()]
    }

    fn plain_text(lines: &[ScreenLine]) -> String {
        lines
            .iter()
            .map(|segments| {
                segments
                    .iter()
                    .map(|(text, _)| text.as_str())
                    .collect::<String>()
            })
            .collect::<Vec<_>>()
            .join("\n")
    }

    #[test]
    fn uptime_formats_minutes_and_seconds() {
        assert_eq!(format_uptime(0), "0:00");
        assert_eq!(format_uptime(5), "0:05");
        assert_eq!(format_uptime(125), "2:05");
    }

    #[test]
    fn uptime_formats_hours() {
        assert_eq!(format_uptime(3600), "1:00:00");
        assert_eq!(format_uptime(3661), "1:01:01");
    }

    #[test]
    fn wrapped_row_count_handles_empty_short_and_long_lines() {
        assert_eq!(
            wrapped_row_count(&vec![(String::new(), Role::Spacer)], 10),
            1
        );
        assert_eq!(
            wrapped_row_count(&vec![("0123456789".to_string(), Role::Muted)], 10),
            1
        );
        assert_eq!(
            wrapped_row_count(&vec![("01234567890".to_string(), Role::Muted)], 10),
            2
        );
    }

    #[test]
    fn content_includes_url_heading_uptime_and_wordmark() {
        let lines = header_lines(&one("http://127.0.0.1:8080"), 42);
        let text = plain_text(&lines);
        assert!(text.contains("dux server running"));
        assert!(text.contains("http://127.0.0.1:8080"));
        assert!(text.contains("up 0:42"));
        assert_eq!(lines[0][0].1, Role::Logo);
        assert_eq!(lines[0][0].0, ASCII_LOGO[0]);
        assert!(!text.contains("return to dux"));
    }

    #[test]
    fn content_lists_all_bound_urls() {
        let urls = vec![
            "http://127.0.0.1:8080".to_string(),
            "http://100.101.102.103:8080".to_string(),
        ];
        let lines = header_lines(&urls, 0);
        assert_eq!(
            lines
                .iter()
                .flatten()
                .filter(|(_, role)| *role == Role::Url)
                .count(),
            2
        );
    }

    #[test]
    fn the_header_leaves_the_reachability_note_to_the_pinned_banner() {
        // The banner pinned on top of the log carries the note, with its
        // warning glyph, exactly as `dux server` prints it; the header saying
        // it again was the same sentence twice on one screen.
        let lines = header_lines(&one("http://127.0.0.1:8080"), 0);
        let text = plain_text(&lines);
        assert!(!text.contains("Reachable"), "{text}");
        assert!(text.contains("http://127.0.0.1:8080"));
    }

    /// The footer names the scroll keys and the exit keys from the bindings, and
    /// every key it names does what it says.
    #[test]
    fn the_footer_names_keys_that_do_what_it_says() {
        let theme = Theme::default_dark();
        let b = bindings();
        let lines = footer_lines(&theme, &b, ShutdownPhase::Serving, 100);
        let text: Vec<String> = lines.iter().map(line_text).collect();
        assert_eq!(
            text,
            vec![
                "<PageUp>/<PageDown> scroll the log  <Home> oldest  <End> latest".to_string(),
                "<q>/<Esc> stop the server and return to dux".to_string(),
                "<Ctrl-c> quit dux entirely".to_string(),
            ]
        );
        for span in lines.iter().flat_map(|line| &line.spans) {
            assert_eq!(span.style.bg, None, "{span:?} names a background");
        }
        let press = |code| screen_key(key(code, KeyModifiers::NONE), &b);
        assert_eq!(
            press(KeyCode::End),
            Some(ScreenKey::Scroll(Action::ScrollToBottom))
        );
        assert_eq!(
            press(KeyCode::Esc),
            Some(ScreenKey::Exit(ExitKind::ReturnToTui))
        );
        assert_eq!(
            press(KeyCode::Char('q')),
            Some(ScreenKey::Exit(ExitKind::ReturnToTui))
        );

        // A narrow screen drops the scroll hints before the way out.
        let narrow = footer_lines(&theme, &b, ShutdownPhase::Serving, 30);
        assert_eq!(line_text(&narrow[2]), "<Ctrl-c> quit dux entirely");
    }

    /// With the option on, the screen's key hints are the terminal UI's
    /// keycaps; with it off, the plain badges.
    #[test]
    fn the_screen_draws_its_key_hints_in_the_option_s_set() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().to_path_buf();
        let paths = DuxPaths {
            config_path: root.join("config.toml"),
            sessions_db_path: root.join("sessions.sqlite3"),
            worktrees_root: root.join("worktrees"),
            lock_path: root.join("dux.lock"),
            socket_path: root.join("dux.sock"),
            root,
        };
        for (icons, way_out) in [
            (
                crate::theme::IconSet::Nerd,
                "\u{E0B6}Ctrl-c\u{E0B4} quit dux entirely",
            ),
            (crate::theme::IconSet::Plain, "<Ctrl-c> quit dux entirely"),
        ] {
            let theme = screen_theme(dux_core::theme::DEFAULT_THEME_NAME, &paths, icons);
            let lines = footer_lines(&theme, &bindings(), ShutdownPhase::Serving, 100);
            assert_eq!(line_text(&lines[2]), way_out, "{icons:?}");
        }
    }

    #[test]
    fn the_footer_appends_the_shutdown_message_as_its_own_muted_line() {
        let theme = Theme::default_dark();
        let lines = footer_lines(
            &theme,
            &bindings(),
            ShutdownPhase::Waiting("Stopping 2 agents..."),
            80,
        );
        assert_eq!(lines.len(), 4, "the hints plus the shutdown line");
        let last = lines.last().expect("shutdown line present");
        assert_eq!(line_text(last), "Stopping 2 agents...");
        assert_eq!(last.spans[0].style.fg, Some(theme.provider_label_fg));
    }
}
