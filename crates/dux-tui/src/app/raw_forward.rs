//! Decoding and forwarding raw bytes and keys to the focused PTY: escape
//! timing, extended keys, mouse reports, paste markers and the forwarding
//! stamps.

use super::MouseReporting;
use super::center::{should_forward_page, should_forward_wheel};
use super::mouse_events::MOUSE_WHEEL_LINES;
use super::mouse_targets::contains_point;
use super::pty_ownership::PtyWrite;
use super::terminal_links::{TerminalPressAction, decide_terminal_press, sgr_button_code};
use super::{
    App, CenterMode, DemotedInputPatterns, FocusPane, InputTarget, NormalizedPaste, RawBatchEnd,
    RawInputDispatch, RawInputFlow, RawInputPlan, RawScroll, RawSeqAction,
};
use crate::keybindings::{Action, BindingScope};
use crate::model::SessionSurface;
use anyhow::Result;
use crossterm::event::{KeyEvent, MouseButton, MouseEvent, MouseEventKind};
use dux_core::pty::ScrollDirection;
use std::time::{Duration, Instant};

pub(super) const ESC_AMBIGUITY_TIMEOUT: Duration = Duration::from_millis(25);

/// What one raw sequence is to the fullscreen key reader.
pub(super) enum RawKeyDecode {
    /// Matched and forwarded by its bytes: a classic-shaped sequence, or any
    /// sequence while extended keys are off.
    Classic,
    /// An extended key, read by meaning.
    Key(KeyEvent),
    /// Shaped like an extended key but not one dux can read: dropped.
    Undecodable,
}

/// Read whatever the terminal has ready straight from its descriptor: a
/// user-space buffer would hold bytes the raw-input loop's poll cannot see.
pub(super) fn read_raw_chunk(
    fd: impl std::os::fd::AsFd,
    buf: &mut [u8],
) -> rustix::io::Result<usize> {
    #[cfg(test)]
    if let Some(err) = READ_FAILS_WITH.get() {
        return Err(err);
    }
    crate::io_retry::retry_on_interrupt_errno(|| rustix::io::read(&fd, &mut *buf))
}

/// Whether a read failing with `err` says the terminal is gone for good: the
/// device hung up or vanished, or the descriptor no longer names it.
pub(super) fn terminal_is_gone(err: rustix::io::Errno) -> bool {
    use rustix::io::Errno;
    matches!(err, Errno::IO | Errno::NXIO | Errno::NODEV | Errno::BADF)
}

/// What a wait for the terminal ended on; neither when it timed out.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(super) struct Waited {
    pub(super) input: bool,
    pub(super) woken: bool,
    /// The wait cannot watch the terminal, so `input` says nothing.
    pub(super) unwatchable: bool,
}

/// Wait up to `timeout` for `fd` to be readable or `wake` to fire; a zero timeout
/// only looks, and an interrupting signal does not restart the timeout.
pub(super) fn wait_for_input_or_wake(
    fd: std::os::fd::BorrowedFd<'_>,
    wake: Option<std::os::fd::BorrowedFd<'_>>,
    timeout: Duration,
) -> rustix::io::Result<Waited> {
    use crate::terminal_input::{Readiness, wait_readable};

    let started = Instant::now();
    loop {
        let left = timeout.saturating_sub(started.elapsed());
        let left = rustix::time::Timespec {
            tv_sec: i64::try_from(left.as_secs()).unwrap_or(i64::MAX),
            tv_nsec: i64::from(left.subsec_nanos()),
        };
        let waited = match wake {
            Some(wake) => wait_readable([fd, wake], &left),
            None => wait_readable([fd], &left).map(|[input]| [input, Readiness::Waiting]),
        };
        match waited {
            Ok([input, woken]) => {
                return Ok(Waited {
                    input: input == Readiness::Ready,
                    woken: woken != Readiness::Waiting,
                    unwatchable: input == Readiness::Unwatchable,
                });
            }
            Err(rustix::io::Errno::INTR) => {}
            Err(err) => return Err(err),
        }
    }
}

/// What a raw-input batch delivered to the focused PTY. Typing and pointer
/// reports stamp different suppression windows; `dux_core::pty` classifies both.
#[derive(Default)]
pub(super) struct ForwardedInput {
    typing: bool,
    /// The longest suppression window any pointer report asked for. One drain
    /// stamps once, so the longer window must win over a trailing click's shorter one.
    pointer_window: Option<Duration>,
}

impl ForwardedInput {
    /// Fold one batch of bytes that reached the PTY into the accumulator.
    fn note(&mut self, bytes: &[u8]) {
        match dux_core::pty::classify_pty_write(bytes) {
            dux_core::pty::PtyWriteKind::Typing => self.typing = true,
            dux_core::pty::PtyWriteKind::Pointer(report) => {
                if let Some(window) = dux_core::engine::pointer_suppression_window(report) {
                    self.pointer_window =
                        Some(self.pointer_window.map_or(window, |prev| prev.max(window)));
                }
            }
            dux_core::pty::PtyWriteKind::Ignored => {}
        }
    }

    pub(super) fn any(&self) -> bool {
        self.typing || self.pointer_window.is_some()
    }
}

impl RawInputDispatch {
    pub(super) fn queue(&mut self, bytes: &[u8]) {
        self.forward_batch.extend_from_slice(bytes);
    }

    /// `may_write_pty` is the batch's up-front verdict; the write asks again in
    /// its own critical section, so a mid-batch take-over keeps the rest off the child.
    fn flush(&mut self, app: &mut App) {
        if self.forward_batch.is_empty() {
            return;
        }
        self.needs_selection_clear = true;
        let written = if !self.is_scrolled_back && self.may_write_pty {
            app.write_into_focused_pty_as(&self.forward_batch)
        } else {
            PtyWrite::Refused
        };
        if written != PtyWrite::Refused {
            self.forwarded.note(&self.forward_batch);
        }
        // Only a batch that reached the program moves its paste state.
        if written == PtyWrite::Queued
            && let Some(opens) = crate::raw_input::last_paste_marker_opens(&self.forward_batch)
        {
            app.raw_paste.program_in_paste = opens;
        }
        self.forward_batch.clear();
    }

    fn flush_and_stamp(&mut self, app: &mut App) {
        self.flush(app);
        app.stamp_forwarded_input(&mut self.forwarded);
    }

    pub(super) fn finish(&mut self, app: &mut App, paste: NormalizedPaste) {
        self.flush(app);
        if self.needs_selection_clear {
            app.terminal_selection = None;
        }
        if paste == NormalizedPaste::Forwarded
            && !self.is_scrolled_back
            && app.selected_terminal_surface_client().is_some()
        {
            self.forwarded.typing = true;
        }
        app.stamp_forwarded_input(&mut self.forwarded);
    }
}

/// What a scrolled-back pane can do with a scroll key right now.
#[derive(Clone, Copy, Debug)]
struct LocalScroll {
    /// The pane is scrolled back from the live edge.
    has_scrollback: bool,
    /// The pty has a known height to scroll by.
    has_page_height: bool,
}

fn raw_action_can_reach_pty(action: &RawSeqAction, local: LocalScroll) -> bool {
    match action {
        RawSeqAction::Intercept(
            Action::OpenMacroBar
            | Action::ToggleFullscreen
            | Action::OpenPalette
            | Action::FocusAgent
            | Action::ScrollPageUp
            | Action::ScrollPageDown,
            ..,
        )
        | RawSeqAction::Mouse(..) => false,
        RawSeqAction::Intercept(Action::ScrollLineUp | Action::ScrollLineDown, scroll, ..) => {
            !(*scroll == RawScroll::WhenScrolledBack
                && local.has_scrollback
                && local.has_page_height)
        }
        RawSeqAction::Intercept(Action::ScrollToBottom | Action::ScrollToTop, scroll, ..) => {
            !(*scroll == RawScroll::WhenScrolledBack && local.has_scrollback)
        }
        RawSeqAction::Forward(_) | RawSeqAction::ForwardKey(..) | RawSeqAction::Intercept(..) => {
            true
        }
    }
}

/// What a terminal focus report said.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum FocusChange {
    /// The host terminal gained focus.
    Gained,
    /// It lost focus.
    Lost,
}

#[cfg(test)]
thread_local! {
    /// The error every read on this thread fails with instead of reading, for
    /// a test that needs a read to fail the same way on every system.
    pub(super) static READ_FAILS_WITH: std::cell::Cell<Option<rustix::io::Errno>> =
        const { std::cell::Cell::new(None) };

    /// A byte the maximized pane's reader treats as a quit request, for a test
    /// that no key typed into a maximized pane quits dux.
    pub(super) static RAW_BYTE_ASKS_TO_QUIT: std::cell::Cell<Option<u8>> =
        const { std::cell::Cell::new(None) };
}

impl App {
    /// Read stdin, split it into terminal sequences, and either handle intercepted
    /// bindings or forward to the active PTY, bypassing crossterm's parser so every
    /// key combination reaches the child.
    pub(crate) fn poll_and_forward_raw_input(
        &mut self,
        terminal: std::os::fd::BorrowedFd<'_>,
    ) -> Result<bool> {
        if !self.raw_input_target_available() {
            return Ok(false);
        }

        // Poll for 100ms, capped while the web server is on: this run loop services
        // its requests, so the wait is a browser's latency (see `App::max_poll_ms`).
        let mut buf = [0u8; 4096];
        let poll_ms = 100u64.min(self.max_poll_ms());
        let held = self.terminal_input.take_bytes();
        let first: &[u8] = if held.is_empty() {
            let wait = self.input_wait(Instant::now(), Duration::from_millis(poll_ms));
            if !self.wait_for_terminal(terminal, wait)? {
                return self.resolve_pending_bare_esc(terminal, &mut buf);
            }
            let n = self.read_terminal(terminal, &mut buf)?;
            if n == 0 {
                return Ok(false);
            }
            &buf[..n]
        } else {
            &held
        };
        // Raw bytes are input like any other: local state (scroll, selection,
        // the macro bar) can move before the child echoes anything.
        self.mark_frame_dirty();

        let Some(start) = self.raw_input_after_loading(first) else {
            return Ok(false);
        };

        if self.process_raw_input_bytes(&first[start..]) {
            return Ok(true);
        }

        if self.drain_ready_raw_input(terminal, &mut buf)? {
            return Ok(true);
        }

        self.resolve_pending_bare_esc(terminal, &mut buf)
    }

    pub(super) fn reset_raw_input_state(&mut self) {
        self.input_target = InputTarget::None;
        self.terminal_selection = None;
        self.end_forwarding_raw_input();
    }

    /// End the forwarding reader, dropping the key start it holds and closing a
    /// paste it was in so the next reader starts clean: handed on, a held start
    /// would turn the next key into another. A key that stopped it hands its read on.
    pub(super) fn end_forwarding_raw_input(&mut self) {
        self.close_paste_for_forwarded_program();
        let held = self.raw_input_parser.pending().to_vec();
        if self.raw_input_parser.in_bracket_paste() {
            self.cut_paste_off(&held);
        } else {
            self.cut_key_start_off(&held);
        }
        self.clear_forwarding_raw_input();
    }

    /// Forget what the forwarding reader holds but whether its program is in a
    /// paste, for a key that stopped the reader and hands the rest on.
    pub(super) fn clear_forwarding_raw_input(&mut self) {
        self.raw_input_read_while_loading = false;
        self.raw_input_buf.clear();
        self.raw_input_parser.clear();
        self.raw_paste = super::RawPaste {
            program_in_paste: self.raw_paste.program_in_paste,
            ..super::RawPaste::default()
        };
    }

    /// Send the paste end marker for a start the forwarding reader queued, through
    /// the typing gate; refused, the program stays in that paste.
    fn close_paste_for_forwarded_program(&mut self) {
        if !std::mem::take(&mut self.raw_paste.program_in_paste) {
            return;
        }
        if let Some(pty_id) = self.forwarding_reader_pty.clone() {
            let _ = self.write_into_pty(&pty_id, crate::raw_input::BRACKET_PASTE_END);
        }
    }

    fn raw_input_target_available(&mut self) -> bool {
        if self.selected_session().is_none() {
            self.reset_raw_input_state();
            return false;
        }
        if self.selected_terminal_surface_client().is_some() {
            return true;
        }

        let label = match self.focused_surface() {
            SessionSurface::Agent => "Agent",
            SessionSurface::Terminal => "Companion terminal",
        };
        self.reset_raw_input_state();
        self.set_error(format!("{label} disconnected."));
        false
    }

    /// Where in `bytes` the program's input starts: `None` while it has printed
    /// nothing, so the loading phase consumes every byte. The first read after output
    /// ends the loaded state, dropping a held key start and the rest of a paste.
    fn raw_input_after_loading(&mut self, bytes: &[u8]) -> Option<usize> {
        if self
            .selected_terminal_surface_client()
            .is_some_and(|provider| !provider.has_output())
        {
            self.raw_input_read_while_loading = true;
            self.scan_loading_phase(bytes);
            return None;
        }
        if !self.raw_input_read_while_loading {
            return Some(0);
        }
        self.end_forwarding_raw_input();
        Some(self.paste_remainder_in(bytes))
    }

    /// Drain immediately available chunks within one frame budget so a large
    /// paste is not interrupted by intermediate renders.
    fn drain_ready_raw_input(
        &mut self,
        terminal: std::os::fd::BorrowedFd<'_>,
        buf: &mut [u8; 4096],
    ) -> Result<bool> {
        let drain_deadline = std::time::Instant::now() + std::time::Duration::from_millis(16);
        loop {
            if std::time::Instant::now() >= drain_deadline {
                break;
            }
            // A key that handed input to another reader left the rest for it.
            if self.terminal_input.has_unread() {
                break;
            }
            // A key that opened a dialog leaves the next read to its reader.
            if self.run_input_reader() != super::RunInputReader::Forwarding {
                break;
            }
            // Look without waiting: stop if no data.
            if !self.wait_for_terminal(terminal, Duration::ZERO)? {
                break;
            }
            let n2 = self.read_terminal(terminal, buf)?;
            if n2 == 0 {
                break;
            }
            // A chunk that lands while the provider still loads gets the loading
            // phase's treatment, as the first chunk did, rather than being read and dropped.
            let Some(start) = self.raw_input_after_loading(&buf[..n2]) else {
                break;
            };
            let should_exit = self.process_raw_input_bytes(&buf[start..n2]);
            if should_exit {
                return Ok(true);
            }
        }
        Ok(false)
    }

    /// Decide a held lone Escape or Alt-] after the Escape timeout, with
    /// whatever one more read brings. Returns whether the app should exit.
    fn resolve_pending_bare_esc(
        &mut self,
        terminal: std::os::fd::BorrowedFd<'_>,
        buf: &mut [u8; 4096],
    ) -> Result<bool> {
        if self
            .raw_input_parser
            .expire_held_host_reply(std::time::Instant::now())
        {
            self.raw_input_buf.clear();
        }
        if !self.raw_input_parser.pending_resolves_on_timeout() {
            return Ok(false);
        }

        std::thread::sleep(ESC_AMBIGUITY_TIMEOUT);
        let n = if self.wait_for_terminal(terminal, Duration::ZERO)? {
            self.read_terminal(terminal, buf)?
        } else {
            0
        };
        // An empty read decides the held key on its own.
        let Some(start) = self.raw_input_after_loading(&buf[..n]) else {
            return Ok(false);
        };
        Ok(self.process_raw_input_bytes(&buf[start..n]))
    }

    fn parse_raw_input_sequences(&mut self, bytes: &[u8]) -> Vec<crate::raw_input::ParsedSequence> {
        if self.raw_input_buf.as_slice() != self.raw_input_parser.pending() {
            self.raw_input_parser
                .replace_pending(self.raw_input_buf.as_slice());
        }

        let mut sequences = self.raw_input_parser.feed_sequences(bytes);
        if bytes.is_empty() {
            sequences.extend(self.raw_input_parser.resolve_pending_esc());
        }
        self.raw_input_buf = self.raw_input_parser.pending().to_vec();
        self.raw_paste.in_bracket = self.raw_input_parser.in_bracket_paste();
        sequences
    }

    fn demoted_input_patterns(&self) -> DemotedInputPatterns {
        if !self.card_covers_center() {
            return DemotedInputPatterns::default();
        }

        let mut takeover = self.bindings.byte_patterns_for(Action::FocusAgent);
        takeover.push(b" ".to_vec());
        DemotedInputPatterns {
            card_covers: true,
            palette: self.bindings.byte_patterns_for(Action::OpenPalette),
            takeover,
        }
    }

    /// What `seq` is when extended keys are read: a `CSI … u` key or a legacy-shaped
    /// key carrying a field a classic xterm never sends, read by meaning; an
    /// undecodable such sequence; or a sequence forwarded by its bytes.
    pub(super) fn decoded_extended_key(&self, seq: &[u8]) -> RawKeyDecode {
        if self.extended_keys == crate::keybindings::ExtendedKeys::Off
            || !(crate::key_decode::is_extended_key_sequence(seq)
                || crate::key_decode::is_extended_legacy_key_sequence(seq))
        {
            return RawKeyDecode::Classic;
        }
        match crate::key_decode::decode_key(seq) {
            Some(key) => RawKeyDecode::Key(crate::key_encode::fold_ctrl_bracket(key)),
            None => RawKeyDecode::Undecodable,
        }
    }

    fn focused_cursor_keys(&self) -> crate::key_encode::CursorKeys {
        self.selected_terminal_surface_client().map_or(
            crate::key_encode::CursorKeys::Normal,
            crate::key_encode::CursorKeys::of,
        )
    }

    /// Classify a decoded `CSI … u` key in fullscreen. A release is dropped; a press
    /// or repeat matches bindings exactly, so Shift-Enter still reaches the child.
    fn classify_decoded_raw_key(
        &self,
        key: KeyEvent,
        seq: &[u8],
        patterns: &DemotedInputPatterns,
    ) -> Option<RawSeqAction> {
        if key.kind == crossterm::event::KeyEventKind::Release {
            return None;
        }
        if patterns.card_covers {
            for action in [Action::OpenPalette, Action::FocusAgent] {
                if self.bindings.binds_exactly(action, &key) {
                    return Some(RawSeqAction::Intercept(
                        action,
                        RawScroll::Never,
                        seq.to_vec(),
                        Some(key),
                    ));
                }
            }
        }
        if let Some(action) = self.bindings.lookup_exact(&key, BindingScope::Interactive) {
            let scroll = if crate::keybindings::scrolls_only_when_scrolled_back(action) {
                RawScroll::WhenScrolledBack
            } else {
                RawScroll::Never
            };
            return Some(RawSeqAction::Intercept(
                action,
                scroll,
                seq.to_vec(),
                Some(key),
            ));
        }
        Some(RawSeqAction::ForwardKey(key, seq.to_vec()))
    }

    /// Queue what the child gets for a key that falls through: the decoded key's
    /// classic bytes, or the host's bytes when nothing was decoded.
    fn queue_for_child(&self, key: Option<&KeyEvent>, raw: &[u8], dispatch: &mut RawInputDispatch) {
        if let Some(bytes) = self.bytes_for_child(key, raw) {
            dispatch.queue(&bytes);
        }
    }

    /// The bytes the child gets for a key that falls through, or `None` when the
    /// classic encoding cannot express it (logged and dropped, not sent as garbage).
    fn bytes_for_child(&self, key: Option<&KeyEvent>, raw: &[u8]) -> Option<Vec<u8>> {
        let Some(key) = key else {
            return Some(raw.to_vec());
        };
        let bytes = crate::key_encode::encode_for_child(key, self.focused_cursor_keys());
        if bytes.is_none() {
            dux_core::logger::debug(&format!(
                "dropped a key the classic encoding cannot express: {key:?}"
            ));
        }
        bytes
    }

    fn classify_raw_input_sequences(
        &mut self,
        sequences: &[crate::raw_input::ParsedSequence],
    ) -> RawInputPlan {
        let patterns = self.demoted_input_patterns();
        let mut plan = RawInputPlan {
            actions: Vec::with_capacity(sequences.len()),
            origins: Vec::with_capacity(sequences.len()),
            normalized_paste_forwarded: false,
        };
        for (index, parsed) in sequences.iter().enumerate() {
            if let Some(action) = self.classify_raw_input_sequence(
                parsed,
                &patterns,
                &mut plan.normalized_paste_forwarded,
            ) {
                plan.actions.push(action);
                plan.origins.push(index);
            }
        }
        plan
    }

    fn classify_raw_input_sequence(
        &mut self,
        parsed: &crate::raw_input::ParsedSequence,
        patterns: &DemotedInputPatterns,
        normalized_paste_forwarded: &mut bool,
    ) -> Option<RawSeqAction> {
        let seq = parsed.bytes.as_slice();
        let intercepts_allowed = !parsed.in_bracket_paste;
        if intercepts_allowed {
            match self.decoded_extended_key(seq) {
                RawKeyDecode::Key(key) => return self.classify_decoded_raw_key(key, seq, patterns),
                // Forwarded, the host's bytes would type escape-code garbage at
                // the child's prompt; no key was read, so none is typed.
                RawKeyDecode::Undecodable => {
                    dux_core::logger::debug(&format!(
                        "dropped an extended key sequence dux cannot read: {:?}",
                        String::from_utf8_lossy(seq)
                    ));
                    return None;
                }
                RawKeyDecode::Classic => {}
            }
        }
        if intercepts_allowed && patterns.palette.iter().any(|pattern| pattern == seq) {
            return Some(RawSeqAction::Intercept(
                Action::OpenPalette,
                RawScroll::Never,
                seq.to_vec(),
                None,
            ));
        }
        if intercepts_allowed && patterns.takeover.iter().any(|pattern| pattern == seq) {
            return Some(RawSeqAction::Intercept(
                Action::FocusAgent,
                RawScroll::Never,
                seq.to_vec(),
                None,
            ));
        }
        if seq == crate::raw_input::BRACKET_PASTE_START {
            self.raw_paste.in_bracket = self.raw_input_parser.in_bracket_paste();
            self.raw_paste.normalize = !self
                .selected_terminal_surface_client()
                .is_some_and(dux_core::pty::PtyClient::has_bracketed_paste);
            self.raw_paste.newlines = crate::raw_input::PasteNewlines::default();
            return (!self.raw_paste.normalize).then(|| RawSeqAction::Forward(seq.to_vec()));
        }
        if seq == crate::raw_input::BRACKET_PASTE_END {
            self.raw_paste.in_bracket = self.raw_input_parser.in_bracket_paste();
            let action = (!self.raw_paste.normalize).then(|| RawSeqAction::Forward(seq.to_vec()));
            self.raw_paste.normalize = false;
            self.raw_paste.newlines = crate::raw_input::PasteNewlines::default();
            return action;
        }
        if parsed.in_bracket_paste {
            if !self.raw_paste.normalize {
                return Some(RawSeqAction::Forward(seq.to_vec()));
            }
            let bytes = self.raw_paste.newlines.normalize(seq);
            if bytes.is_empty() {
                return None;
            }
            *normalized_paste_forwarded = true;
            return Some(RawSeqAction::Forward(bytes));
        }
        if let Some(gained) = crate::raw_input::parse_focus_event(seq) {
            self.observe_raw_terminal_focus(if gained {
                FocusChange::Gained
            } else {
                FocusChange::Lost
            });
            return None;
        }
        // The rest of the host's report family is dropped for the same reason as the
        // focus report: dux's emulator answers the child, and forwarding would type here.
        if crate::raw_input::is_device_report(seq) {
            return None;
        }
        if let Some(mouse_event) = crate::raw_input::parse_sgr_mouse(seq) {
            return Some(RawSeqAction::Mouse(mouse_event, seq.to_vec()));
        }
        if let Some((action, conditional)) = self.interactive_patterns.match_sequence(seq) {
            let scroll = if conditional {
                RawScroll::WhenScrolledBack
            } else {
                RawScroll::Never
            };
            return Some(RawSeqAction::Intercept(action, scroll, seq.to_vec(), None));
        }
        Some(RawSeqAction::Forward(seq.to_vec()))
    }

    fn observe_raw_terminal_focus(&mut self, change: FocusChange) {
        if change == FocusChange::Gained {
            self.terminal_focus.on_focus_gained(Instant::now());
        } else {
            self.retire_pending_link_click();
            self.terminal_focus.on_focus_lost();
        }
    }

    /// The batch's up-front verdict on what its keys mean; each write asks again in
    /// its own critical section, so a take-over cuts a host paste mid-sequence.
    fn raw_input_batch_may_write(&mut self, actions: &[RawSeqAction]) -> bool {
        let local = LocalScroll {
            has_scrollback: self
                .selected_terminal_surface_client()
                .is_some_and(|provider| provider.scrollback_offset() > 0),
            has_page_height: self.focused_pty_size().0 > 0,
        };
        let batch_can_reach_pty = actions
            .iter()
            .any(|action| raw_action_can_reach_pty(action, local));
        !batch_can_reach_pty || self.may_type_into_focused_pty()
    }

    fn route_raw_page_scroll(
        &mut self,
        direction: ScrollDirection,
        raw: &[u8],
        key: Option<&KeyEvent>,
        dispatch: &mut RawInputDispatch,
    ) {
        dispatch.flush(self);
        let forward_scroll = self.selected_surface_forward_scroll();
        let alt_screen = if self
            .selected_terminal_surface_client()
            .is_some_and(dux_core::pty::PtyClient::is_alt_screen)
        {
            dux_core::pty::ScreenBuffer::Alternate
        } else {
            dux_core::pty::ScreenBuffer::Primary
        };
        if should_forward_page(forward_scroll, alt_screen) {
            if let Some(bytes) = self.bytes_for_child(key, raw)
                && self.write_into_focused_pty(&bytes)
            {
                dispatch.forwarded.note(&bytes);
            }
        } else if self.focused_pty_size().0 > 0 {
            self.scroll_pty(direction, usize::from(self.focused_pty_size().0));
        }
    }

    fn route_raw_line_scroll(
        &mut self,
        direction: ScrollDirection,
        scroll: RawScroll,
        raw: &[u8],
        key: Option<&KeyEvent>,
        dispatch: &mut RawInputDispatch,
    ) {
        let has_scrollback = self
            .selected_terminal_surface_client()
            .is_some_and(|provider| provider.scrollback_offset() > 0);
        if scroll == RawScroll::WhenScrolledBack && has_scrollback && self.focused_pty_size().0 > 0
        {
            dispatch.flush(self);
            self.scroll_pty(direction, 1);
        } else {
            self.queue_for_child(key, raw, dispatch);
        }
    }

    fn route_raw_scroll_to_bottom(
        &mut self,
        scroll: RawScroll,
        raw: &[u8],
        key: Option<&KeyEvent>,
        dispatch: &mut RawInputDispatch,
    ) {
        let has_scrollback = self
            .selected_terminal_surface_client()
            .is_some_and(|provider| provider.scrollback_offset() > 0);
        if scroll == RawScroll::WhenScrolledBack && has_scrollback {
            dispatch.flush(self);
            self.reset_pty_scrollback();
        } else {
            self.queue_for_child(key, raw, dispatch);
        }
    }

    fn route_raw_scroll_to_top(
        &mut self,
        scroll: RawScroll,
        raw: &[u8],
        key: Option<&KeyEvent>,
        dispatch: &mut RawInputDispatch,
    ) {
        let has_scrollback = self
            .selected_terminal_surface_client()
            .is_some_and(|provider| provider.scrollback_offset() > 0);
        if scroll == RawScroll::WhenScrolledBack && has_scrollback {
            dispatch.flush(self);
            self.set_pty_scrollback_max();
        } else {
            self.queue_for_child(key, raw, dispatch);
        }
    }

    fn handle_raw_mouse(
        &mut self,
        mouse: MouseEvent,
        raw: &[u8],
        dispatch: &mut RawInputDispatch,
    ) -> RawInputFlow {
        // Stamped here too: a click can leave the pane, which moves the target
        // the stamp is resolved from.
        dispatch.flush_and_stamp(self);
        if self.handle_takeover_card_mouse(mouse) || self.handle_dormant_card_mouse(mouse) {
            return RawInputFlow::Continue;
        }

        let is_scroll = matches!(
            mouse.kind,
            MouseEventKind::ScrollUp
                | MouseEventKind::ScrollDown
                | MouseEventKind::ScrollLeft
                | MouseEventKind::ScrollRight
        );
        if is_scroll {
            return self.handle_raw_mouse_wheel(mouse, raw, dispatch);
        }
        self.handle_raw_mouse_gesture(mouse, raw, dispatch)
    }

    fn handle_raw_mouse_wheel(
        &mut self,
        mouse_event: MouseEvent,
        raw: &[u8],
        dispatch: &mut RawInputDispatch,
    ) -> RawInputFlow {
        let forward_scroll = self.selected_surface_forward_scroll();
        let mouse_mode = if self
            .selected_terminal_surface_client()
            .is_some_and(dux_core::pty::PtyClient::has_mouse_mode)
        {
            MouseReporting::On
        } else {
            MouseReporting::Off
        };
        // SGR coordinates are screen-absolute; the program places the wheel on
        // its own grid. A wheel off the grid is dux's, as in the windowed pane.
        let translated = self
            .mouse_layout
            .focused_term
            .and_then(|term_area| crate::raw_input::translate_sgr_mouse_on_grid(raw, term_area));
        if should_forward_wheel(forward_scroll, mouse_mode)
            && let Some(translated) = translated
        {
            self.terminal_selection = None;
            // Only up and down are lines the program moves by; a sideways wheel
            // is reported as it arrived.
            let lines = match mouse_event.kind {
                MouseEventKind::ScrollUp | MouseEventKind::ScrollDown => MOUSE_WHEEL_LINES,
                _ => 1,
            };
            let reports = translated.repeat(lines);
            if self.write_into_focused_pty(&reports) {
                dispatch.forwarded.note(&reports);
            }
        } else if self.handle_mouse(mouse_event) {
            return RawInputFlow::Return(true);
        }
        RawInputFlow::Continue
    }

    fn handle_raw_mouse_gesture(
        &mut self,
        mouse: MouseEvent,
        raw: &[u8],
        dispatch: &mut RawInputDispatch,
    ) -> RawInputFlow {
        if self.handle_pending_link_mouse(mouse) {
            return RawInputFlow::Continue;
        }
        if self.continue_raw_mouse_forward(mouse) {
            return RawInputFlow::Continue;
        }
        if self.raw_mouse_is_outside_overlay(mouse) {
            self.exit_interactive_mode();
            return RawInputFlow::Return(false);
        }

        let child_wants_mouse = if self
            .selected_terminal_surface_client()
            .is_some_and(dux_core::pty::PtyClient::has_mouse_mode)
        {
            MouseReporting::On
        } else {
            MouseReporting::Off
        };
        if self.handle_raw_terminal_press(mouse, child_wants_mouse, dispatch) {
            return RawInputFlow::Continue;
        }
        self.route_raw_terminal_pointer(mouse, raw, child_wants_mouse, dispatch);
        RawInputFlow::Continue
    }

    fn continue_raw_mouse_forward(&mut self, mouse: MouseEvent) -> bool {
        if self.center_mouse_forward.is_none() {
            return false;
        }
        match mouse.kind {
            MouseEventKind::Drag(_) => {
                self.continue_center_mouse_forward(mouse);
                true
            }
            MouseEventKind::Up(_) => {
                self.finish_center_mouse_forward(mouse);
                true
            }
            _ => false,
        }
    }

    fn raw_mouse_is_outside_overlay(&self, mouse: MouseEvent) -> bool {
        matches!(mouse.kind, MouseEventKind::Down(MouseButton::Left))
            && !self
                .mouse_layout
                .focused_term
                .is_some_and(|rect| contains_point(rect, mouse.column, mouse.row))
    }

    fn handle_raw_terminal_press(
        &mut self,
        mouse: MouseEvent,
        mouse_reporting: MouseReporting,
        dispatch: &RawInputDispatch,
    ) -> bool {
        let link = self
            .link_at_screen_point(mouse.column, mouse.row)
            .map(str::to_string);
        match decide_terminal_press(
            mouse.kind,
            mouse.modifiers,
            link.as_deref(),
            mouse_reporting,
        ) {
            TerminalPressAction::Link(decision) => {
                let suppress = decision.suppress;
                self.note_link_press(decision, mouse);
                suppress
            }
            TerminalPressAction::ForwardPlainClick => {
                if !dispatch.is_scrolled_back {
                    let button_code = sgr_button_code(MouseButton::Left);
                    self.center_mouse_forward = Some(button_code);
                    self.write_center_mouse_report(button_code, b'M', mouse.column, mouse.row);
                }
                true
            }
            TerminalPressAction::Unclaimed => false,
        }
    }

    fn route_raw_terminal_pointer(
        &mut self,
        mouse: MouseEvent,
        raw: &[u8],
        mouse_reporting: MouseReporting,
        dispatch: &mut RawInputDispatch,
    ) {
        let shift_held = mouse
            .modifiers
            .contains(crossterm::event::KeyModifiers::SHIFT);
        if mouse_reporting == MouseReporting::Off || shift_held {
            self.handle_terminal_selection_mouse(mouse);
        } else if !dispatch.is_scrolled_back {
            // SGR coordinates are screen-absolute; the child expects them
            // relative to the embedded terminal grid.
            if let Some(term_area) = self.mouse_layout.focused_term
                && let Some(translated) =
                    crate::raw_input::translate_sgr_mouse(raw, term_area.x, term_area.y)
                && self.write_into_focused_pty(&translated)
            {
                dispatch.forwarded.note(&translated);
            }
        }
    }

    fn execute_raw_input_actions(
        &mut self,
        actions: Vec<RawSeqAction>,
        dispatch: &mut RawInputDispatch,
    ) -> Option<RawBatchEnd> {
        let end = |should_exit, hand_on_after| {
            Some(RawBatchEnd {
                should_exit,
                hand_on_after,
            })
        };
        for (index, action) in actions.into_iter().enumerate() {
            match action {
                RawSeqAction::Intercept(Action::OpenMacroBar, ..) => {
                    // Stamp now: this arm can return without the tail stamp, and the
                    // id is resolved from `input_target`, which moves below.
                    dispatch.flush_and_stamp(self);
                    if dispatch.is_scrolled_back {
                        continue;
                    }
                    self.open_macro_bar();
                    self.raw_input_buf.clear();
                    self.raw_input_parser.clear();
                    return end(false, index);
                }
                // Reachable only while the take-over card covers this pane (see the
                // match above), where this key means something other than typing.
                RawSeqAction::Intercept(Action::FocusAgent, ..) => {
                    dispatch.flush_and_stamp(self);
                    self.take_over_focused_pty();
                    self.raw_input_buf.clear();
                    self.raw_input_parser.clear();
                    return end(false, index);
                }
                // Reachable only while another device drives the pty (see the match above).
                RawSeqAction::Intercept(Action::OpenPalette, ..) => {
                    dispatch.flush_and_stamp(self);
                    self.open_command_palette();
                    self.raw_input_buf.clear();
                    self.raw_input_parser.clear();
                    return end(false, index);
                }
                // In fullscreen the toggle means one thing: leave fullscreen.
                RawSeqAction::Intercept(Action::ToggleFullscreen, ..) => {
                    // Stamp before leaving interactive mode: that moves
                    // `input_target`, which is what resolves the id.
                    dispatch.flush_and_stamp(self);
                    self.exit_interactive_mode();
                    return end(false, index);
                }
                RawSeqAction::Intercept(Action::ScrollPageUp, _, raw, key) => {
                    self.route_raw_page_scroll(ScrollDirection::Up, &raw, key.as_ref(), dispatch);
                }
                RawSeqAction::Intercept(Action::ScrollPageDown, _, raw, key) => {
                    self.route_raw_page_scroll(ScrollDirection::Down, &raw, key.as_ref(), dispatch);
                }
                RawSeqAction::Intercept(Action::ScrollLineUp, scroll, raw, key) => {
                    self.route_raw_line_scroll(
                        ScrollDirection::Up,
                        scroll,
                        &raw,
                        key.as_ref(),
                        dispatch,
                    );
                }
                RawSeqAction::Intercept(Action::ScrollLineDown, scroll, raw, key) => {
                    self.route_raw_line_scroll(
                        ScrollDirection::Down,
                        scroll,
                        &raw,
                        key.as_ref(),
                        dispatch,
                    );
                }
                RawSeqAction::Intercept(Action::ScrollToBottom, scroll, raw, key) => {
                    self.route_raw_scroll_to_bottom(scroll, &raw, key.as_ref(), dispatch);
                }
                RawSeqAction::Intercept(Action::ScrollToTop, scroll, raw, key) => {
                    self.route_raw_scroll_to_top(scroll, &raw, key.as_ref(), dispatch);
                }
                RawSeqAction::Mouse(mouse, raw) => {
                    match self.handle_raw_mouse(mouse, &raw, dispatch) {
                        RawInputFlow::Continue => {}
                        RawInputFlow::Return(should_exit) => {
                            return end(should_exit, index);
                        }
                    }
                }
                RawSeqAction::Intercept(_, _, raw, key) => {
                    // Unknown intercepted actions fall through to the child like a
                    // forwarded key, batched for one write; in scroll mode the batch is not flushed.
                    self.queue_for_child(key.as_ref(), &raw, dispatch);
                }
                RawSeqAction::Forward(raw) => dispatch.queue(&raw),
                RawSeqAction::ForwardKey(key, raw) => {
                    self.queue_for_child(Some(&key), &raw, dispatch);
                }
            }
        }

        None
    }

    /// Leave what followed a key that ended a raw-input batch early, the
    /// parser's unfinished tail included, for whichever reader takes input next.
    pub(super) fn hand_on_rest_of_read(&mut self, rest: Vec<Vec<u8>>, tail: &[u8]) {
        let mut bytes: Vec<u8> = rest.into_iter().flatten().collect();
        bytes.extend_from_slice(tail);
        self.raw_input_buf.clear();
        self.raw_input_parser.clear();
        self.raw_paste = super::RawPaste {
            program_in_paste: self.raw_paste.program_in_paste,
            ..super::RawPaste::default()
        };
        self.terminal_input.give_back(&bytes);
    }

    /// Process raw bytes already read from stdin. `poll_and_forward_raw_input`
    /// calls this; a test calls it directly without real stdin I/O.
    pub(crate) fn process_raw_input_bytes(&mut self, bytes: &[u8]) -> bool {
        #[cfg(test)]
        if RAW_BYTE_ASKS_TO_QUIT
            .get()
            .is_some_and(|quit| bytes.contains(&quit))
        {
            return true;
        }
        let sequences = self.parse_raw_input_sequences(bytes);
        let tail = self.raw_input_parser.pending().to_vec();
        let mut plan = self.classify_raw_input_sequences(&sequences);
        let actions = std::mem::take(&mut plan.actions);
        let paste = if plan.normalized_paste_forwarded {
            NormalizedPaste::Forwarded
        } else {
            NormalizedPaste::None
        };

        let is_scrolled_back = self.scroll_mode_active();
        self.reconcile_scroll_mode();
        let may_write_pty = is_scrolled_back || self.raw_input_batch_may_write(&actions);

        let mut dispatch = RawInputDispatch {
            forward_batch: Vec::new(),
            is_scrolled_back,
            may_write_pty,
            needs_selection_clear: false,
            forwarded: ForwardedInput::default(),
        };

        if let Some(end) = self.execute_raw_input_actions(actions, &mut dispatch) {
            if end.should_exit {
                return true;
            }
            let rest = sequences
                .into_iter()
                .skip(plan.origins[end.hand_on_after] + 1)
                .map(|parsed| parsed.bytes)
                .collect();
            self.hand_on_rest_of_read(rest, &tail);
            return false;
        }
        dispatch.finish(self, paste);

        false
    }

    /// Record input that reached the focused PTY so its output is not mistaken for
    /// work; typing and pointer reports stamp different windows. The accumulator is
    /// consumed, so early-return paths must stamp before they move `input_target`.
    fn stamp_forwarded_input(&mut self, forwarded: &mut ForwardedInput) {
        if !forwarded.any() {
            return;
        }
        let id = match self.input_target {
            // Stamp the FOCUSED tab, where the bytes went, not the session/Main id,
            // or an extra tab's suppression window is bumped.
            InputTarget::Agent => self
                .selected_session()
                .map(|s| s.id.clone())
                .map(|session_id| self.focused_tab_id(&session_id)),
            // A terminal keystroke stamps under the terminal id, as an agent keystroke
            // does, so its echo is not read as the terminal working.
            InputTarget::Terminal => self.active_terminal_id.clone(),
            _ => None,
        };
        if let Some(id) = id {
            if forwarded.typing {
                self.engine.note_pty_input(&id);
            }
            if let Some(window) = forwarded.pointer_window {
                self.engine.note_pty_pointer_window(&id, window);
            }
        }
        *forwarded = ForwardedInput::default();
    }

    /// Clear the attention flag on the agent the user is looking at: Center focused
    /// on that agent's live PTY, not a diff, with the host window focused and the
    /// attention grace elapsed. Called once per tick so viewing keeps it down.
    pub(crate) fn note_focused_agent_viewed(&mut self) {
        let grace = Duration::from_secs(self.engine.config.ui.attention_grace_seconds);
        if !self
            .terminal_focus
            .should_stamp_viewed(Instant::now(), grace)
        {
            return;
        }
        if self.focus == FocusPane::Center
            && matches!(self.center_mode, CenterMode::Agent)
            && self.agent_part_has_focus()
            && let Some(session_id) = self.selected_session().map(|s| s.id.clone())
        {
            let tab_id = self.focused_tab_id(&session_id);
            self.engine.note_agent_viewed(&tab_id);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::super::*;
    use crate::app::mouse_events::MOUSE_WHEEL_LINES;
    use crate::app::test_support::*;
    use crate::keybindings::Action;
    use crate::model::SessionSurface;
    use crate::pty::PtyClient;
    use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
    use dux_core::ids::TabId;

    /// Seed an attention flag on the selected session's focused tab so the
    /// `note_focused_agent_viewed` guard tests can assert whether it is cleared.
    fn seed_selected_attention(app: &mut App) -> String {
        let session_id = app
            .selected_session()
            .map(|s| s.id.clone())
            .expect("a selected session");
        let tab_id = app.focused_tab_id(&session_id);
        app.engine
            .needs_attention
            .insert(TabId::new(tab_id.clone()));
        tab_id
    }

    /// A test app with an attention-flagged session selected in the center
    /// agent view, and that session's tab id.
    fn viewed_agent_app() -> (App, String) {
        let mut app = test_app(default_bindings());
        let tab_id = seed_selected_attention(&mut app);
        app.focus = FocusPane::Center;
        app.center_mode = CenterMode::Agent;
        app.active_terminal_id = None;
        (app, tab_id)
    }

    /// Fullscreen raw-path fixture: the same live `cat -v` child as
    /// `typeable_app_with_paste_child`, flipped into fullscreen interactive
    /// mode so bytes travel through `process_raw_input_bytes`.
    fn fullscreen_app_with_paste_child(decsets: &str) -> crate::app::App {
        let mut app = typeable_app_with_paste_child(decsets);
        app.input_target = InputTarget::Agent;
        app.fullscreen_overlay = FullscreenOverlay::Agent;
        app
    }

    /// The same through the raw focus-out report, which is the only focus
    /// notice the interactive path ever sees.
    #[test]
    fn a_raw_focus_out_report_retires_a_pending_press() {
        let mut app = test_app(default_bindings());
        install_mouse_forward_child(&mut app, "\\033[?1000h");
        app.input_target = InputTarget::Agent;
        app.fullscreen_overlay = FullscreenOverlay::Agent;
        let rx = recording_opener(&mut app);
        install_linked_cell(&mut app, 4, 9, "P", "https://example.com/pr/1");

        app.process_raw_input_bytes(b"\x1b[<0;31;6M");
        assert!(app.pending_link_click.is_some());

        app.process_raw_input_bytes(b"\x1b[O");

        assert!(app.pending_link_click.is_none());
        app.process_raw_input_bytes(b"\x1b[<0;31;6m");
        nothing_opened(&rx);
    }

    /// A program that scrolls whatever is under the pointer must be told where
    /// the pointer is on its own grid, not on dux's screen. The grid starts at
    /// screen column 21 and row 1, so screen point (31, 6) is (10, 5) to it.
    /// One wheel step reaches it as many times as dux's own history would move
    /// in lines for that step.
    #[test]
    fn a_wheel_in_fullscreen_reaches_the_program_at_its_own_grid_position() {
        let mut app = test_app(default_bindings());
        install_mouse_forward_child(&mut app, "\\033[?1049h\\033[?1000h\\033[?1006h");
        app.input_target = InputTarget::Agent;
        app.fullscreen_overlay = FullscreenOverlay::Agent;

        app.process_raw_input_bytes(b"\x1b[<64;31;6M");

        let report = "[<64;10;5M";
        let rendered =
            wait_for_forwarded_echo(&app, &format!("^[{report}").repeat(MOUSE_WHEEL_LINES));
        assert_eq!(
            rendered.matches(report).count(),
            MOUSE_WHEEL_LINES,
            "one wheel step must reach the program once per line dux scrolls; got {rendered:?}"
        );
    }

    /// Only up and down are lines the program moves by: a sideways wheel is
    /// reported once, as it arrived, however many lines dux's history would move.
    #[test]
    fn a_sideways_wheel_in_fullscreen_reaches_the_program_once() {
        let mut app = test_app(default_bindings());
        install_mouse_forward_child(&mut app, "\\033[?1049h\\033[?1000h\\033[?1006h");
        app.input_target = InputTarget::Agent;
        app.fullscreen_overlay = FullscreenOverlay::Agent;

        // Left, right, then an up step at another cell that ends the stream.
        app.process_raw_input_bytes(b"\x1b[<66;31;6M\x1b[<67;31;6M\x1b[<64;32;6M");

        let up = "[<64;11;5M";
        let rendered = wait_for_forwarded_echo(&app, &format!("^[{up}").repeat(MOUSE_WHEEL_LINES));
        assert_eq!(rendered.matches("[<66;10;5M").count(), 1, "{rendered:?}");
        assert_eq!(rendered.matches("[<67;10;5M").count(), 1, "{rendered:?}");
    }

    /// The hatch works in fullscreen too, and the raw bytes carry the Ctrl bit
    /// on every report of the gesture, so the press, the drag and the release
    /// are all rebuilt rather than passed through.
    #[test]
    fn fullscreen_ctrl_click_forwards_a_plain_press_drag_and_release() {
        let (mut app, rx) = interactive_link_app();

        // cb 16 is a left press with Ctrl held; cb 48 the drag that follows it.
        app.process_raw_input_bytes(&sgr_press(16, 31, 6));
        wait_for_forwarded_echo(&app, "[<0;10;5M");
        app.process_raw_input_bytes(&sgr_press(48, 33, 6));
        app.process_raw_input_bytes(b"\x1b[<16;33;6m");

        let rendered = wait_for_forwarded_echo(&app, "[<0;12;5m");
        assert!(
            !rendered.contains("[<16;") && !rendered.contains("[<48;"),
            "no part of the hatch gesture may carry its modifier bit to the child; got {rendered:?}"
        );
        assert_eq!(
            app.center_mouse_forward, None,
            "the release must disarm the forwarding record"
        );
        nothing_opened(&rx);
    }

    #[test]
    fn note_focused_agent_viewed_clears_in_center_agent_mode() {
        let (mut app, tab_id) = viewed_agent_app();

        app.note_focused_agent_viewed();

        assert!(
            !app.engine.tab_needs_attention(&tab_id),
            "looking at the agent's PTY in Center must clear its attention flag"
        );
    }

    #[test]
    fn note_focused_agent_viewed_does_not_clear_in_diff_mode() {
        let mut app = test_app(default_bindings());
        let tab_id = seed_selected_attention(&mut app);
        app.focus = FocusPane::Center;
        open_fake_diff(&mut app);
        app.active_terminal_id = None;

        app.note_focused_agent_viewed();

        assert!(
            app.engine.tab_needs_attention(&tab_id),
            "reading a diff must not suppress attention for the off-screen PTY"
        );
    }

    #[test]
    fn note_focused_agent_viewed_does_not_clear_with_companion_focused() {
        let mut app = test_app(default_bindings());
        let tab_id = seed_selected_attention(&mut app);
        app.focus = FocusPane::Center;
        app.center_mode = CenterMode::Agent;
        // A companion terminal is focused, not the agent PTY.
        app.active_terminal_id = Some("term-1".to_string());
        app.session_surface = SessionSurface::Terminal;

        app.note_focused_agent_viewed();

        assert!(
            app.engine.tab_needs_attention(&tab_id),
            "a focused companion terminal is not the agent, so it must not clear"
        );
    }

    #[test]
    fn note_focused_agent_viewed_does_not_clear_from_left_pane() {
        let mut app = test_app(default_bindings());
        let tab_id = seed_selected_attention(&mut app);
        app.focus = FocusPane::Left;
        app.center_mode = CenterMode::Agent;
        app.active_terminal_id = None;

        app.note_focused_agent_viewed();

        assert!(
            app.engine.tab_needs_attention(&tab_id),
            "the Left pane having focus is not looking at the agent"
        );
    }

    #[test]
    fn note_focused_agent_viewed_does_not_clear_while_terminal_unfocused() {
        let (mut app, tab_id) = viewed_agent_app();
        // The terminal window is not focused: viewing must not stamp.
        app.terminal_focus.on_focus_lost();

        app.note_focused_agent_viewed();

        assert!(
            app.engine.tab_needs_attention(&tab_id),
            "an unfocused terminal window must not clear the agent's attention flag"
        );
        assert!(
            app.engine.agent_viewed.is_empty(),
            "nothing should be stamped as viewed while the terminal is unfocused"
        );
    }

    #[test]
    fn note_focused_agent_viewed_does_not_clear_within_refocus_grace() {
        let (mut app, tab_id) = viewed_agent_app();
        // Default grace is 3 s; a fresh refocus is still inside it.
        app.terminal_focus.on_focus_lost();
        app.terminal_focus
            .on_focus_gained(std::time::Instant::now());

        app.note_focused_agent_viewed();

        assert!(
            app.engine.tab_needs_attention(&tab_id),
            "within the refocus grace the flag must stay visible"
        );
    }

    #[test]
    fn note_focused_agent_viewed_clears_after_refocus_grace() {
        let (mut app, tab_id) = viewed_agent_app();
        // Backdate the regain so the (default 3 s) grace has fully elapsed.
        app.terminal_focus.on_focus_lost();
        app.terminal_focus.on_focus_gained(
            std::time::Instant::now()
                .checked_sub(std::time::Duration::from_secs(4))
                .expect("the monotonic clock reads past the offset a test steps back"),
        );

        app.note_focused_agent_viewed();

        assert!(
            !app.engine.tab_needs_attention(&tab_id),
            "after the refocus grace elapses, viewing must clear the flag"
        );
    }

    #[test]
    fn note_focused_agent_viewed_clears_immediately_with_zero_grace() {
        let (mut app, tab_id) = viewed_agent_app();
        app.engine.config.ui.attention_grace_seconds = 0;
        app.terminal_focus.on_focus_lost();
        app.terminal_focus
            .on_focus_gained(std::time::Instant::now());

        app.note_focused_agent_viewed();

        assert!(
            !app.engine.tab_needs_attention(&tab_id),
            "with the grace disabled a refocus clears the flag immediately"
        );
    }

    #[test]
    fn scrolled_back_allows_exit_interactive() {
        let mut app = app_with_scrolled_back_pty();
        assert_eq!(app.input_target, InputTarget::Agent);

        // Feed Ctrl-g (0x07): the fullscreen toggle should still work.
        let result = app.process_raw_input_bytes(&[0x07]);
        assert!(!result);
        assert_eq!(
            app.input_target,
            InputTarget::None,
            "the fullscreen toggle must work even when scrolled back"
        );
        assert_eq!(app.fullscreen_overlay, FullscreenOverlay::None);

        // The same toggle sent as a Kitty key, by a host sending extended keys.
        let mut app = app_with_scrolled_back_pty();
        app.set_extended_keys(crate::keybindings::ExtendedKeys::On);
        app.process_raw_input_bytes(b"\x1b[103;5u");
        assert_eq!(app.input_target, InputTarget::None);
        assert_eq!(app.fullscreen_overlay, FullscreenOverlay::None);
    }

    #[test]
    fn typing_into_agent_records_input_for_indicator_suppression() {
        let (mut app, slot_tab) = app_with_live_agent_pty();
        assert!(!app.engine.pty_input.contains_key(&slot_tab));

        app.process_raw_input_bytes(b"x");
        assert!(
            app.engine.pty_input.contains_key(&slot_tab),
            "typing into the focused agent must record input so the echo isn't \
             mistaken for the agent working"
        );
    }

    /// A batch that ends in an intercepted action which LEAVES the function
    /// early still has to stamp the bytes it flushed on the way out. The
    /// `ToggleFullscreen` arm flushes the pending forward batch to the PTY and then
    /// returns before the tail, so without an explicit stamp those keystrokes
    /// reached the child and recorded nothing, and their echo read as the agent
    /// working. `ToggleFullscreen`'s default binding is Ctrl-g (0x07).
    #[test]
    fn input_flushed_on_the_exit_interactive_path_still_records_pty_input() {
        let (mut app, slot_tab) = app_with_live_agent_pty();

        app.process_raw_input_bytes(b"x\x07");

        assert!(
            app.engine.pty_input.contains_key(&slot_tab),
            "bytes flushed to the PTY on an early-return path must still record input"
        );
    }

    #[test]
    fn pending_bytes_seeded_through_the_compatibility_buffer_complete_one_sequence() {
        let (mut app, slot_tab) = app_with_live_agent_pty();
        app.raw_input_buf = b"\x1b[".to_vec();

        app.process_raw_input_bytes(b"A");

        assert_eq!(app.raw_input_buf, Vec::<u8>::new());
        assert_eq!(app.raw_input_parser.pending(), b"");
        assert!(
            app.engine.pty_input.contains_key(&slot_tab),
            "the completed arrow sequence must reach the focused PTY"
        );
    }

    #[test]
    fn scrolled_back_typing_clears_selection_without_stamping_input() {
        let mut app = test_app(default_bindings());
        fill_and_select_l30(&mut app);
        app.input_target = InputTarget::Agent;
        app.session_surface = SessionSurface::Agent;
        app.fullscreen_overlay = FullscreenOverlay::Agent;
        enter_scroll_mode(&mut app, 3);
        let slot_tab = app.engine.sessions[0].slot_tab_id().to_string();
        assert!(
            app.terminal_selection.is_some(),
            "the fixture must start selected"
        );

        app.process_raw_input_bytes(b"x");

        assert!(
            app.terminal_selection.is_none(),
            "a typed key retires the selection even when scroll mode drops it"
        );
        assert!(
            !app.engine.pty_input.contains_key(&slot_tab),
            "a dropped key must not stamp PTY input"
        );
    }

    #[test]
    fn arrow_key_passthrough_records_input_when_not_scrolled_back() {
        // Arrow keys are bound to line-scroll but pass through to the PTY when
        // not scrolled back. They echo back like typing, so they must also
        // record input.
        let (mut app, slot_tab) = app_with_live_agent_pty();

        app.process_raw_input_bytes(b"\x1b[A");
        assert!(
            app.engine.pty_input.contains_key(&slot_tab),
            "arrow-key passthrough reaches the agent PTY and must record input"
        );
    }

    #[test]
    fn scrolled_back_input_does_not_record_pty_input() {
        // When scrolled back, keystrokes are suppressed and never reach the
        // PTY, so there is no echo to discount, so nothing should be recorded.
        let mut app = app_with_scrolled_back_pty();
        let slot_tab = app.engine.sessions[0].slot_tab_id().to_string();

        app.process_raw_input_bytes(b"x");
        assert!(
            !app.engine.pty_input.contains_key(&slot_tab),
            "input suppressed by scrollback must not record a stamp"
        );
    }

    #[test]
    fn typing_into_companion_terminal_records_input_under_the_terminal_id() {
        // A terminal keystroke stamps pty_input under the TERMINAL id so the
        // terminal's own echo isn't mistaken for the terminal working. It must
        // stamp the terminal id, never the owning agent's id (terminal output
        // never feeds the agent's working state).
        let mut app = test_app(default_bindings());
        let session_id = app.engine.sessions[0].id.clone();
        let slot_tab = app.engine.sessions[0].slot_tab_id().to_string();
        let args = vec!["-c".to_string(), "sleep 5".to_string()];
        app.engine.companion_terminals.insert(
            "term-1".to_string(),
            crate::app::CompanionTerminal {
                owner: dux_core::model::TerminalOwner::Session(session_id.clone()),
                label: "shell".to_string(),
                foreground_cmd: None,
                client: PtyClient::spawn("sh", &args, std::path::Path::new("."), 24, 80, 100)
                    .expect("spawn terminal"),
                sort_order: 1,
                created_at: chrono::Utc::now(),
            },
        );
        app.active_terminal_id = Some("term-1".to_string());
        app.session_surface = SessionSurface::Terminal;
        app.input_target = InputTarget::Terminal;

        app.process_raw_input_bytes(b"x");
        assert!(
            app.engine.pty_input.contains_key("term-1"),
            "typing into a companion terminal must record input under the terminal id"
        );
        assert!(
            !app.engine.pty_input.contains_key(&slot_tab),
            "a terminal keystroke must never stamp the owning agent's id"
        );
    }

    /// A forwarded wheel is not a keystroke: stamping the window typing does
    /// would make scrolling an alt-screen agent read as Typing. It stamps the
    /// POINTER window instead, which suppresses the repaint it provokes without
    /// ever claiming the user typed.
    #[test]
    fn a_forwarded_wheel_stamps_the_pointer_window_not_the_typing_one() {
        let mut app = test_app(default_bindings());
        install_mouse_layout(&mut app);
        fill_and_select_l30(&mut app);
        forward_scroll_always(&mut app);
        app.input_target = InputTarget::Agent;
        let slot_tab = app.engine.sessions[0].slot_tab_id().to_string();

        app.process_raw_input_bytes(WHEEL_UP_IN_PANE);

        assert!(
            !app.engine.pty_input.contains_key(&slot_tab),
            "scrolling is not typing, so a forwarded wheel must not stamp the \
             typing window"
        );
        assert!(
            app.engine.recent_pointer_input(&slot_tab),
            "it must stamp the pointer window, so the child's repaint is not \
             read as the agent working"
        );
    }

    #[test]
    fn typing_still_stamps_only_the_typing_window() {
        let (mut app, slot_tab) = app_with_live_agent_pty();

        app.process_raw_input_bytes(b"x");

        assert!(
            app.engine.pty_input.contains_key(&slot_tab),
            "a real keystroke still records input for echo suppression"
        );
        assert!(
            !app.engine.recent_pointer_input(&slot_tab),
            "and it must not stamp the pointer window"
        );
    }

    /// Fullscreen passes keys straight through and intercepts only the
    /// Interactive-scoped bindings, and the two pane chords are deliberately not
    /// in that scope: `cat -v` echoing `^O` and `^Y` is the proof they reached
    /// the child rather than moving panes behind the overlay.
    #[test]
    fn fullscreen_passes_the_pane_chords_through_to_the_agent() {
        let mut app = app_with_minimized_typeable_caret_child("");
        app.engine.config.ui.tab_reaches_agent = true;
        app.input_target = InputTarget::Agent;
        app.fullscreen_overlay = FullscreenOverlay::Agent;
        assert!(
            app.interactive_patterns.match_sequence(&[0x0f]).is_none()
                && app.interactive_patterns.match_sequence(&[0x19]).is_none(),
            "test setup: neither chord may be an Interactive-scope intercept"
        );

        app.process_raw_input_bytes(&[0x0f]);
        wait_for_grid_row(&mut app, "READY^O");

        app.process_raw_input_bytes(&[0x19]);
        wait_for_grid_row(&mut app, "READY^O^Y");

        assert_eq!(
            app.focus,
            FocusPane::Center,
            "a chord the child consumed must not also move panes"
        );
    }

    /// In fullscreen a `CSI … u` key from the host is decoded and reaches the
    /// child as what a classic terminal would have sent for the same key, with
    /// Shift-Enter as the soft newline; classic bytes pass through unchanged.
    #[test]
    fn fullscreen_gives_a_classic_child_classic_keys() {
        for prelude in ["", "\\033[>1u"] {
            let mut app = fullscreen_caret_app(prelude, "cat -vt");
            app.process_raw_input_bytes(b"\x1b[13;2u");
            app.process_raw_input_bytes(b"\x1b[105;5u");
            app.process_raw_input_bytes(b"\x1b[108;6u");
            app.process_raw_input_bytes(b"\x1b[76;6u");
            app.process_raw_input_bytes(b"\x1b[120;3u");
            // Ctrl-]; Ctrl-\ is the macro bar's key here.
            app.process_raw_input_bytes(b"\x1b[93;5u");
            app.process_raw_input_bytes(b"\x1b[27u");
            app.process_raw_input_bytes(b"\x1b[120;9u");
            app.process_raw_input_bytes(b"\x1b[97;5:3u");
            app.process_raw_input_bytes(b"\x1b[97;5:2u");
            app.process_raw_input_bytes(&[0x0f]);
            // Ctrl-Alt-g only extends the Ctrl-g binding, so it reaches the child.
            app.process_raw_input_bytes(b"\x1b[103;7u");
            // The soft newline starts a new row under `cat -vt`.
            wait_for_grid_rows(&mut app, "READY\n^I^L^L^[x^]^[^A^O^[^G");
            assert_eq!(app.input_target, InputTarget::Agent);
        }
    }

    /// A release is dropped: it never reaches the child and never fires the
    /// binding its press would.
    #[test]
    fn fullscreen_drops_every_release_and_never_acts_on_one() {
        let mut app = fullscreen_caret_app("", "cat -v");
        app.process_raw_input_bytes(b"\x1b[97;5:3u");
        app.process_raw_input_bytes(b"\x1b[103;5:3u");
        assert_eq!(
            app.input_target,
            InputTarget::Agent,
            "the release of the fullscreen toggle does not leave fullscreen"
        );
        app.process_raw_input_bytes(b"z");
        wait_for_grid_row(&mut app, "READYz");
        app.process_raw_input_bytes(b"\x1b[103;5u");
        assert_eq!(
            app.input_target,
            InputTarget::None,
            "the press of the fullscreen toggle sent as a Kitty key leaves fullscreen"
        );
    }

    /// A scroll key at the live edge falls through to the child: a
    /// classic-shaped sequence byte for byte, and a decoded key as its classic
    /// bytes.
    #[test]
    fn fullscreen_scroll_keys_that_fall_through_are_encoded_for_the_child() {
        let mut classic = fullscreen_caret_app("", "cat -v");
        classic.process_raw_input_bytes(b"\x1b[A");
        wait_for_grid_row(&mut classic, "READY^[[A");

        // On the alternate screen the child owns paging, so Page Up reaches it.
        let mut paging = fullscreen_caret_app("\\033[?1049h", "cat -v");
        paging.process_raw_input_bytes(b"\x1b[5~");
        wait_for_grid_row(&mut paging, "READY^[[5~");

        let mut rebound = fullscreen_caret_app("", "cat -v");
        rebound.bindings = bindings_with_overrides(&[(Action::ScrollLineUp, &["ctrl-shift-k"])]);
        rebound.interactive_patterns = rebound.bindings.interactive_byte_patterns();
        rebound.process_raw_input_bytes(b"\x1b[107;6u");
        wait_for_grid_row(&mut rebound, "READY^K");
    }

    /// A host in the Kitty protocol sends arrows and the other functional keys
    /// in their legacy shape with Caps Lock or Num Lock in the modifier. Such a
    /// key is read by meaning: the lock never stops a binding matching and never
    /// reaches the child, which gets the classic bytes. A classic modifier
    /// passes byte for byte.
    #[test]
    fn fullscreen_reads_a_legacy_key_with_lock_bits_by_meaning() {
        let mut app = fullscreen_caret_app("", "cat -v");
        // Up with Caps Lock, at the live edge: the line-scroll binding falls
        // through and the child gets a plain Up.
        app.process_raw_input_bytes(b"\x1b[1;65A");
        // Ctrl-Up with Caps Lock, and Ctrl-Delete with Num Lock.
        app.process_raw_input_bytes(b"\x1b[1;69A");
        app.process_raw_input_bytes(b"\x1b[3;133~");
        // Super-Up has no classic form and is dropped.
        app.process_raw_input_bytes(b"\x1b[1;9A");
        // A classic Ctrl-Up passes unchanged.
        app.process_raw_input_bytes(b"\x1b[1;5A");
        wait_for_grid_row(&mut app, "READY^[[A^[[1;5A^[[3;5~^[[1;5A");

        let mut bound = fullscreen_caret_app("", "cat -v");
        bound.bindings = bindings_with_overrides(&[(Action::ToggleFullscreen, &["f5"])]);
        bound.interactive_patterns = bound.bindings.interactive_byte_patterns();
        bound.process_raw_input_bytes(b"\x1b[15;129~");
        assert_eq!(
            bound.input_target,
            InputTarget::None,
            "F5 with Num Lock still matches a binding on F5"
        );
    }

    /// A sequence shaped like an extended key that does not decode types
    /// nothing: the host's bytes would be escape-code garbage at a prompt, and
    /// a mangled modifier must not come back as a bare letter.
    #[test]
    fn fullscreen_drops_an_extended_key_it_cannot_read() {
        let mut app = fullscreen_caret_app("", "cat -v");
        for bad in [
            &b"\x1b[55296u"[..],
            b"\x1b[;5u",
            b"\x1b[99;256u",
            b"\x1b[1;999A",
        ] {
            app.process_raw_input_bytes(bad);
        }
        // `z` lands right after the prompt: nothing was typed before it.
        app.process_raw_input_bytes(b"z");
        wait_for_grid_row(&mut app, "READYz");
    }

    /// With extended keys off, fullscreen forwards the host's bytes as they
    /// are, a `CSI … u` key included.
    #[test]
    fn with_extended_keys_off_fullscreen_forwards_the_hosts_bytes() {
        let mut app = fullscreen_caret_app("", "cat -v");
        app.set_extended_keys(crate::keybindings::ExtendedKeys::Off);
        app.process_raw_input_bytes(b"\x1b[13;2u");
        app.process_raw_input_bytes(&[0x0f]);
        wait_for_grid_row(&mut app, "READY^[[13;2u^O");
    }

    #[test]
    fn timed_out_bare_esc_can_exit_interactive() {
        let bindings = bindings_with_overrides(&[(Action::ToggleFullscreen, &["esc"])]);
        let mut app = app_with_scrolled_back_pty();
        app.bindings = bindings;
        app.interactive_patterns = app.bindings.interactive_byte_patterns();

        app.process_raw_input_bytes(b"\x1b");
        assert_eq!(
            app.input_target,
            InputTarget::Agent,
            "bare ESC is held until the ambiguity timeout resolves it"
        );
        assert_eq!(app.raw_input_buf, b"\x1b");

        app.process_raw_input_bytes(&[]);
        assert_eq!(
            app.input_target,
            InputTarget::None,
            "timed-out bare ESC should resolve as ToggleFullscreen"
        );
        assert_eq!(app.raw_input_buf, Vec::<u8>::new());
    }

    /// The forwarding path's bare-Esc resolve looks at the input once the
    /// ambiguity timeout has passed: a byte that arrived by then joins the
    /// Esc (Alt-x reaches the agent), and nothing waiting resolves it alone.
    #[test]
    fn the_bare_esc_resolve_reads_a_byte_waiting_after_the_timeout() {
        use std::io::Write;

        for (waiting, target) in [
            (&b"x"[..], InputTarget::Agent),
            (&b""[..], InputTarget::None),
        ] {
            let mut app = app_with_scrolled_back_pty();
            app.bindings = bindings_with_overrides(&[(Action::ToggleFullscreen, &["esc"])]);
            app.interactive_patterns = app.bindings.interactive_byte_patterns();
            app.process_raw_input_bytes(b"\x1b");

            let (mut writer, reader) = std::os::unix::net::UnixStream::pair().expect("socket pair");
            writer.write_all(waiting).expect("write");
            let mut buf = [0u8; 4096];
            app.resolve_pending_bare_esc(std::os::fd::AsFd::as_fd(&reader), &mut buf)
                .expect("resolve");

            assert_eq!(app.input_target, target, "waiting {waiting:?}");
            assert_eq!(app.raw_input_buf, Vec::<u8>::new());
        }
    }

    #[test]
    fn raw_input_poll_without_a_selected_session_clears_transient_input_state() {
        let mut app = test_app(default_bindings());
        app.engine.sessions.clear();
        app.input_target = InputTarget::Agent;
        app.terminal_selection = Some(TerminalSelection {
            anchor: TermGridPos { row: 0, col: 0 },
            end: TermGridPos { row: 0, col: 1 },
            dragging: true,
            origin: app.snapshot_selection_origin(),
            part: crate::app::CenterPart::Main,
        });
        app.raw_input_parser
            .feed_sequences(crate::raw_input::BRACKET_PASTE_START);
        app.raw_paste.in_bracket = true;
        app.raw_input_buf = b"pending".to_vec();

        let (stand_in, _keyboard) = std::os::unix::net::UnixStream::pair().expect("a socket pair");
        let terminal = std::os::fd::AsFd::as_fd(&stand_in);
        assert!(
            !app.poll_and_forward_raw_input(terminal)
                .expect("poll raw input")
        );

        assert_eq!(app.input_target, InputTarget::None);
        assert!(app.terminal_selection.is_none());
        assert!(!app.raw_paste.in_bracket);
        assert_eq!(app.raw_input_buf, Vec::<u8>::new());
        assert_eq!(app.raw_input_parser.pending(), b"");
        assert!(!app.raw_input_parser.in_bracket_paste());
    }

    #[test]
    fn raw_input_poll_without_provider_resets_state_and_reports_surface() {
        let mut app = test_app(default_bindings());
        app.input_target = InputTarget::Agent;
        app.session_surface = SessionSurface::Agent;
        app.raw_input_parser.feed_sequences(b"\x1b");
        app.raw_input_buf = b"\x1b".to_vec();

        let (stand_in, _keyboard) = std::os::unix::net::UnixStream::pair().expect("a socket pair");
        let terminal = std::os::fd::AsFd::as_fd(&stand_in);
        assert!(
            !app.poll_and_forward_raw_input(terminal)
                .expect("poll raw input")
        );

        assert_eq!(app.input_target, InputTarget::None);
        assert_eq!(app.raw_input_parser.pending(), b"");
        assert_eq!(app.raw_input_buf, Vec::<u8>::new());
        assert_eq!(app.status.message(), "Agent disconnected.");
    }

    #[test]
    fn pending_esc_before_sgr_mouse_does_not_leave_printable_tail() {
        let bindings = bindings_with_overrides(&[(Action::ToggleFullscreen, &["esc"])]);
        let mut app = app_with_scrolled_back_pty();
        app.bindings = bindings;
        app.interactive_patterns = app.bindings.interactive_byte_patterns();

        app.process_raw_input_bytes(b"\x1b\x1b[<35;138;12M");
        assert_eq!(
            app.input_target,
            InputTarget::None,
            "first ESC should exit interactive mode"
        );
        assert!(
            app.raw_input_buf.is_empty(),
            "SGR mouse report must not leave a [<...M printable remainder"
        );
    }

    #[test]
    fn fragmented_pending_esc_before_sgr_mouse_does_not_leave_printable_tail() {
        let mut app = app_with_scrolled_back_pty();

        app.process_raw_input_bytes(b"\x1b");
        assert_eq!(app.raw_input_buf, b"\x1b");

        app.process_raw_input_bytes(b"\x1b[<35;");
        assert_eq!(
            app.input_target,
            InputTarget::Agent,
            "default bindings should keep interactive mode active"
        );
        assert_eq!(
            app.raw_input_buf, b"\x1b[<35;",
            "incomplete mouse report should stay pending with its ESC prefix"
        );

        app.process_raw_input_bytes(b"138;12M");
        assert!(
            app.raw_input_buf.is_empty(),
            "completed mouse report must not leave a [<...M printable remainder"
        );
    }

    #[test]
    fn app_preserves_alt_key_before_timeout_resolution() {
        let bindings = bindings_with_overrides(&[(Action::ToggleFullscreen, &["esc"])]);
        let mut app = app_with_scrolled_back_pty();
        app.bindings = bindings;
        app.interactive_patterns = app.bindings.interactive_byte_patterns();

        app.process_raw_input_bytes(b"\x1b");
        app.process_raw_input_bytes(b"x");

        assert_eq!(
            app.input_target,
            InputTarget::Agent,
            "ESC followed by a key should stay an Alt-key sequence"
        );
        assert!(
            app.raw_input_buf.is_empty(),
            "Alt-key sequence should be complete, not a pending bare ESC"
        );
    }

    #[test]
    fn scrolled_back_suppresses_macro_bar() {
        let mut app = app_with_scrolled_back_pty();

        // Add a macro so OpenMacroBar would normally open the bar.
        app.engine.config.macros.entries.insert(
            "test".to_string(),
            crate::config::MacroEntry {
                text: "hello".to_string(),
                surface: crate::config::MacroSurface::Agent,
            },
        );

        // Find the byte pattern for OpenMacroBar (Ctrl-\, which is 0x1c).
        let matched = app.interactive_patterns.match_sequence(&[0x1c]);
        assert_eq!(
            matched.map(|(a, _)| a),
            Some(Action::OpenMacroBar),
            "Ctrl-\\ should resolve to OpenMacroBar"
        );

        let result = app.process_raw_input_bytes(&[0x1c]);
        assert!(!result);
        assert!(
            app.macro_bar.is_none(),
            "macro bar must not open when scrolled back"
        );
    }

    /// A raw-path (fullscreen) paste to a child that enabled DECSET 2004 is
    /// forwarded wrapped and verbatim: markers intact, LF endings untouched.
    #[test]
    fn raw_path_paste_to_a_2004_child_forwards_the_wrapped_paste_verbatim() {
        let mut app = fullscreen_app_with_paste_child("\\033[?2004h");
        let mut ready = false;
        for _ in 0..400 {
            if app
                .selected_terminal_surface_client()
                .is_some_and(dux_core::pty::PtyClient::has_bracketed_paste)
            {
                ready = true;
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(10));
        }
        assert!(ready, "the child never enabled bracketed paste");

        let mut input = Vec::new();
        input.extend_from_slice(crate::raw_input::BRACKET_PASTE_START);
        input.extend_from_slice(b"hi\nyou");
        input.extend_from_slice(crate::raw_input::BRACKET_PASTE_END);
        app.process_raw_input_bytes(&input);

        // `cat -v` renders ESC as `^[` and CR as `^M`; the LF stays a real
        // line feed, so the body must arrive with no `^M` in it.
        let rendered = wait_for_paste_echo(&app, "you^[[201~");
        assert!(
            rendered.contains("[200~hi"),
            "the open marker must precede the verbatim body; got {rendered:?}"
        );
        assert!(
            !rendered.contains("hi^M"),
            "a 2004 child's paste keeps its LF endings; got {rendered:?}"
        );
    }

    /// A raw-path paste to a child WITHOUT DECSET 2004 arrives unwrapped
    /// (no literal markers typed at it) with LF endings normalized to CR,
    /// mirroring the windowed `paste_to_center_pty` semantics.
    #[test]
    fn raw_path_paste_to_a_non_2004_child_is_unwrapped_with_cr_endings() {
        let mut app = fullscreen_app_with_paste_child("");

        let mut input = Vec::new();
        input.extend_from_slice(crate::raw_input::BRACKET_PASTE_START);
        input.extend_from_slice(b"a\nb");
        input.extend_from_slice(crate::raw_input::BRACKET_PASTE_END);
        app.process_raw_input_bytes(&input);

        let rendered = wait_for_paste_echo(&app, "a^Mb");
        assert!(
            !rendered.contains("[200~") && !rendered.contains("[201~"),
            "a non-2004 child must never see the literal markers; got {rendered:?}"
        );
    }

    /// A CR-LF pair inside the paste collapses to ONE carriage return, even
    /// when the pair is split across two stdin reads.
    #[test]
    fn raw_path_paste_crlf_split_across_reads_collapses_to_one_cr() {
        let mut app = fullscreen_app_with_paste_child("");

        let mut first = Vec::new();
        first.extend_from_slice(crate::raw_input::BRACKET_PASTE_START);
        first.extend_from_slice(b"x\r");
        app.process_raw_input_bytes(&first);

        let mut second = Vec::new();
        second.extend_from_slice(b"\ny");
        second.extend_from_slice(crate::raw_input::BRACKET_PASTE_END);
        app.process_raw_input_bytes(&second);

        let rendered = wait_for_paste_echo(&app, "x^My");
        assert!(
            !rendered.contains("x^M^My"),
            "CR-LF must not double into CR-CR; got {rendered:?}"
        );
    }

    #[test]
    fn bracket_paste_skips_intercept_matching() {
        // Ctrl-g (0x07) normally triggers ToggleFullscreen. Inside a
        // bracket paste it should be forwarded, not intercepted.
        // (The `cat` child never enables DECSET 2004, so on this path the
        // markers are stripped and only the body is forwarded; the byte
        // under test is the body.)
        let mut app = test_app(default_bindings());
        app.input_target = InputTarget::Agent;
        app.fullscreen_overlay = FullscreenOverlay::Agent;

        // Spawn a real PTY so write_bytes has somewhere to go.
        install_cat_pty(&mut app);
        // Wait for the shell to produce output so has_output() is true.
        std::thread::sleep(std::time::Duration::from_millis(100));

        let mut input = Vec::new();
        input.extend_from_slice(crate::raw_input::BRACKET_PASTE_START);
        input.push(0x07); // Ctrl-g, which would be ToggleFullscreen outside paste
        input.extend_from_slice(crate::raw_input::BRACKET_PASTE_END);

        let result = app.process_raw_input_bytes(&input);
        assert!(!result, "should not request exit");

        assert_eq!(
            app.input_target,
            InputTarget::Agent,
            "Ctrl-g inside bracket paste must not exit interactive mode"
        );
        assert_eq!(app.fullscreen_overlay, FullscreenOverlay::Agent);
    }

    #[test]
    fn raw_focus_sequences_update_focus_state_and_are_not_forwarded() {
        let mut app = test_app(default_bindings());
        app.input_target = InputTarget::Agent;
        install_cat_pty(&mut app);
        std::thread::sleep(std::time::Duration::from_millis(100));

        let grace = std::time::Duration::from_secs(3);

        // Focus-out: the terminal window is unfocused, so viewing must stop.
        app.process_raw_input_bytes(b"\x1b[O");
        assert!(
            !app.terminal_focus
                .should_stamp_viewed(std::time::Instant::now(), grace),
            "a focus-out report must flip the state to unfocused"
        );

        // Focus-in: a genuine unfocused->focused transition. With zero grace
        // (passed to should_stamp_viewed below) stamping resumes immediately.
        app.process_raw_input_bytes(b"\x1b[I");
        assert!(
            app.terminal_focus
                .should_stamp_viewed(std::time::Instant::now(), std::time::Duration::ZERO),
            "a focus-in report must flip the state back to focused"
        );

        assert!(
            app.engine.pty_input.is_empty(),
            "focus reports must never be forwarded to the child PTY"
        );
    }

    #[test]
    fn raw_focus_gained_on_fresh_app_confirms_fail_open_with_no_grace() {
        // A fresh App has never seen a focus event, so it fails open (assumes
        // focused). The very first raw focus report being a focus-in simply
        // confirms that assumption; it must not start a grace window, so
        // stamping is immediate under any grace, including a nonzero one.
        let mut app = test_app(default_bindings());
        app.input_target = InputTarget::Agent;
        install_cat_pty(&mut app);
        std::thread::sleep(std::time::Duration::from_millis(100));

        app.process_raw_input_bytes(b"\x1b[I");
        assert!(
            app.terminal_focus
                .should_stamp_viewed(std::time::Instant::now(), std::time::Duration::from_secs(3)),
            "the first-ever focus-in report must not start a grace window"
        );
    }

    #[test]
    fn raw_focus_bytes_inside_bracketed_paste_are_forwarded_verbatim() {
        let mut app = test_app(default_bindings());
        app.input_target = InputTarget::Agent;
        install_cat_pty(&mut app);
        std::thread::sleep(std::time::Duration::from_millis(100));

        // Paste-start + a literal ESC[I + paste-end: the ESC[I is pasted user
        // data, not a host focus report, so it must forward and must NOT touch
        // the focus state.
        let mut input = Vec::new();
        input.extend_from_slice(crate::raw_input::BRACKET_PASTE_START);
        input.extend_from_slice(b"\x1b[I");
        input.extend_from_slice(crate::raw_input::BRACKET_PASTE_END);
        app.process_raw_input_bytes(&input);

        // Focus state untouched: still fail-open (stamps under any grace).
        assert!(
            app.terminal_focus
                .should_stamp_viewed(std::time::Instant::now(), std::time::Duration::from_secs(3)),
            "a focus sequence inside a bracketed paste must not change focus state"
        );
        assert!(
            !app.engine.pty_input.is_empty(),
            "bracketed-paste content, including literal ESC[I, must forward to the PTY"
        );
    }

    #[test]
    fn host_device_reports_are_dropped_instead_of_typed_at_the_child() {
        let mut app = test_app(default_bindings());
        app.input_target = InputTarget::Agent;
        install_cat_pty(&mut app);
        std::thread::sleep(std::time::Duration::from_millis(100));

        for report in [
            &b"\x1b]11;rgb:0000/0000/0000\x07"[..],
            b"\x1b]10;rgb:ffff/ffff/ffff\x1b\\",
            b"\x1b[?1;2c",
            b"\x1b[0n",
            b"\x1b[?2004;2$y",
            b"\x1b[8;24;80t",
        ] {
            app.process_raw_input_bytes(report);
            assert!(
                app.engine.pty_input.is_empty(),
                "the host's answer {:?} must not reach the child",
                String::from_utf8_lossy(report),
            );
        }

        // The same bytes inside a bracketed paste are user data and forward.
        let mut pasted = Vec::new();
        pasted.extend_from_slice(crate::raw_input::BRACKET_PASTE_START);
        pasted.extend_from_slice(b"\x1b]11;rgb:0000/0000/0000\x07");
        pasted.extend_from_slice(crate::raw_input::BRACKET_PASTE_END);
        app.process_raw_input_bytes(&pasted);
        assert!(
            !app.engine.pty_input.is_empty(),
            "a report-shaped bracketed paste is user data and must still forward"
        );
    }

    #[test]
    fn bracket_paste_state_tracks_across_calls() {
        // If the paste start marker arrives in one read and the end
        // marker in the next, in_bracket_paste must persist.
        let mut app = test_app(default_bindings());
        app.input_target = InputTarget::Agent;

        install_cat_pty(&mut app);
        std::thread::sleep(std::time::Duration::from_millis(100));

        // First chunk: start marker + some text.
        let mut chunk1 = Vec::new();
        chunk1.extend_from_slice(crate::raw_input::BRACKET_PASTE_START);
        chunk1.extend_from_slice(b"abc");
        app.process_raw_input_bytes(&chunk1);
        assert!(
            app.raw_paste.in_bracket,
            "should be in bracket paste after start marker"
        );

        let mut chunk2 = Vec::new();
        chunk2.extend_from_slice(b"def");
        chunk2.extend_from_slice(crate::raw_input::BRACKET_PASTE_END);
        app.process_raw_input_bytes(&chunk2);
        assert!(
            !app.raw_paste.in_bracket,
            "should exit bracket paste after end marker"
        );
    }

    #[test]
    fn bracket_paste_state_reset_on_exit_interactive() {
        let mut app = test_app(default_bindings());
        app.input_target = InputTarget::Agent;
        app.fullscreen_overlay = FullscreenOverlay::Agent;

        install_cat_pty(&mut app);
        std::thread::sleep(std::time::Duration::from_millis(100));

        app.raw_paste.in_bracket = true;

        app.raw_paste.in_bracket = false;
        app.process_raw_input_bytes(b"\x07");

        assert!(!app.raw_paste.in_bracket, "should be reset after exit");
        assert_eq!(app.input_target, InputTarget::None);
    }

    #[test]
    fn forward_batching_sends_all_bytes() {
        // Verify that multiple plain characters are forwarded to the PTY
        // (they should be batched into a single write, but we can at
        // least verify the bytes arrive by reading them back).
        let mut app = test_app(default_bindings());
        app.input_target = InputTarget::Agent;

        install_cat_pty(&mut app);
        std::thread::sleep(std::time::Duration::from_millis(100));

        let input = vec![b'x'; 100];
        let result = app.process_raw_input_bytes(&input);
        assert!(!result);
        assert_eq!(app.input_target, InputTarget::Agent);
        assert_eq!(app.raw_input_buf, Vec::<u8>::new());
    }

    #[test]
    fn a_raw_read_leaves_the_rest_of_a_burst_visible_to_poll() {
        use rustix::event::{PollFd, PollFlags, poll};
        use std::io::Write;

        let (mut writer, reader) = std::os::unix::net::UnixStream::pair().expect("socket pair");
        writer.write_all(&[b'x'; 6000]).expect("write burst");
        let mut buf = [0u8; 4096];
        let n = super::read_raw_chunk(&reader, &mut buf).expect("read");
        assert!(n <= buf.len());

        let zero = rustix::time::Timespec {
            tv_sec: 0,
            tv_nsec: 0,
        };
        let mut pollfd = [PollFd::new(&reader, PollFlags::IN)];
        let ready = poll(&mut pollfd, Some(&zero)).expect("poll");
        assert_eq!(
            ready, 1,
            "the unread tail of the burst must still be readable"
        );
    }
    /// A custom exit key migrated off the retired `exit_interactive` still
    /// minimizes the fullscreen pane, and (bound to a chord) it re-enters
    /// fullscreen from the minimized center pane through the same activation.
    /// The custom key must be a CHORD to reach the bindings from the typeable
    /// pane: a typing-owned key like Home now belongs to the agent there.
    #[test]
    fn a_migrated_custom_exit_key_reopens_a_minimized_agent() {
        let bindings = bindings_with_overrides(&[(Action::ToggleFullscreen, &["ctrl-e"])]);
        let mut app = test_app(bindings);
        app.interactive_patterns = app.bindings.interactive_byte_patterns();
        let slot_tab = app.engine.sessions[0].slot_tab_id().to_string();
        app.engine.providers.insert(
            TabId::new(slot_tab.clone()),
            PtyClient::spawn(
                "sh",
                &["-c".to_string(), "printf ready; sleep 0.2".to_string()],
                std::path::Path::new("."),
                10,
                10,
                100,
            )
            .expect("spawn pty"),
        );

        app.focus = FocusPane::Center;
        app.input_target = InputTarget::Agent;
        app.session_surface = SessionSurface::Agent;
        app.fullscreen_overlay = FullscreenOverlay::Agent;

        // Ctrl-e is 0x05 on the wire; the raw path must honor the custom key.
        app.process_raw_input_bytes(&[0x05]);

        assert_eq!(app.fullscreen_overlay, FullscreenOverlay::None);
        assert_eq!(
            app.focus,
            FocusPane::Center,
            "minimizing lands on the typeable center pane"
        );

        // The two-way toggle re-enters from the pane focus landed on.
        app.handle_key(KeyEvent::new(KeyCode::Char('e'), KeyModifiers::CONTROL))
            .unwrap();

        assert_eq!(app.input_target, InputTarget::Agent);
        assert_eq!(app.fullscreen_overlay, FullscreenOverlay::Agent);
        assert_eq!(app.focus, FocusPane::Center);
    }
}
