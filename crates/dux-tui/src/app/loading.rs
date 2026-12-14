//! Leaving interactive mode, and the input the loading phase scans for the key
//! that leaves it.

use super::mouse_targets::contains_point;
use super::raw_forward::RawKeyDecode;
use super::{App, FullscreenOverlay, InputTarget};
use crate::keybindings::{Action, BindingScope};
use crossterm::event::{MouseButton, MouseEventKind};
use std::time::Instant;

impl App {
    /// Reset all state associated with interactive mode and show a status message.
    pub(crate) fn exit_interactive_mode(&mut self) {
        let return_to_projects = matches!(self.input_target, InputTarget::Agent);
        // Snap the PTY to the live edge before the surface fields reset, mirroring
        // entering interactive mode; a scrolled-back view would freeze on stale content.
        self.reset_pty_scrollback();
        // Focus stays on the part that was being typed into.
        self.input_target = InputTarget::None;
        self.fullscreen_overlay = FullscreenOverlay::None;
        self.terminal_selection = None;
        self.clear_forwarding_raw_input();
        let key = self.bindings.label_for(Action::ToggleFullscreen);
        if return_to_projects {
            // Promise typing only when the minimized pane actually types, since
            // the provider can have died in the same breath as the minimize.
            if self.center_typeable() {
                self.set_info(format!(
                    "Minimized the agent pane. dux keys are active again and \
                     typing still reaches the agent. Press {key} for fullscreen."
                ));
            } else {
                self.set_info(format!(
                    "Minimized the agent pane. dux keys are active again. \
                     Press {key} to go fullscreen again."
                ));
            }
        } else {
            self.set_info(format!(
                "Exited the fullscreen terminal. Press {key} to reopen it."
            ));
        }
    }

    /// The index in `sequences` of the first `ToggleFullscreen` key or left
    /// click outside the fullscreen overlay, pasted content aside.
    fn loading_phase_exit(&self, sequences: &[crate::raw_input::ParsedSequence]) -> Option<usize> {
        sequences.iter().position(|parsed| {
            let seq = parsed.bytes.as_slice();
            if parsed.in_bracket_paste {
                return false;
            }
            // By meaning for a decoded `CSI … u` key and by bytes for
            // everything else.
            let toggles = match self.decoded_extended_key(seq) {
                RawKeyDecode::Key(key) => {
                    key.kind != crossterm::event::KeyEventKind::Release
                        && self.bindings.lookup_exact(&key, BindingScope::Interactive)
                            == Some(Action::ToggleFullscreen)
                }
                RawKeyDecode::Undecodable => false,
                RawKeyDecode::Classic => matches!(
                    self.interactive_patterns.match_sequence(seq),
                    Some((Action::ToggleFullscreen, _))
                ),
            };
            // The same click-outside dismiss `process_raw_input_bytes` makes.
            let clicks_outside = crate::raw_input::parse_sgr_mouse(seq).is_some_and(|mouse_ev| {
                matches!(mouse_ev.kind, MouseEventKind::Down(MouseButton::Left))
                    && !self
                        .mouse_layout
                        .focused_term
                        .is_some_and(|rect| contains_point(rect, mouse_ev.column, mouse_ev.row))
            });
            toggles || clicks_outside
        })
    }

    /// Scan loading-phase sequences for terminal focus reports, since this phase
    /// suppresses input forwarding; the sequences must come from the shared parser.
    pub(crate) fn scan_loading_phase_focus(
        &mut self,
        sequences: &[crate::raw_input::ParsedSequence],
    ) {
        for parsed in sequences {
            let seq = parsed.bytes.as_slice();
            if seq == crate::raw_input::BRACKET_PASTE_START
                || seq == crate::raw_input::BRACKET_PASTE_END
            {
                continue;
            }
            if parsed.in_bracket_paste {
                continue;
            }
            if let Some(gained) = crate::raw_input::parse_focus_event(seq) {
                if gained {
                    self.terminal_focus.on_focus_gained(Instant::now());
                } else {
                    self.terminal_focus.on_focus_lost();
                }
            }
        }
    }

    /// Feed loading-phase bytes through the shared parser, apply focus reports, and
    /// leave fullscreen on a key or click that asks to, handing the rest on.
    pub(crate) fn scan_loading_phase(&mut self, new_bytes: &[u8]) -> bool {
        let mut sequences = self.raw_input_parser.feed_sequences(new_bytes);
        if new_bytes.is_empty() {
            sequences.extend(self.raw_input_parser.resolve_pending_esc());
        }
        self.raw_input_buf = self.raw_input_parser.pending().to_vec();
        self.raw_paste.in_bracket = self.raw_input_parser.in_bracket_paste();
        self.scan_loading_phase_focus(&sequences);
        let Some(exit) = self.loading_phase_exit(&sequences) else {
            return false;
        };
        let tail = self.raw_input_parser.pending().to_vec();
        let rest = sequences
            .into_iter()
            .skip(exit + 1)
            .map(|parsed| parsed.bytes)
            .collect();
        self.exit_interactive_mode();
        self.hand_on_rest_of_read(rest, &tail);
        true
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    use crate::app::test_support::*;
    use crate::app::{CenterMode, FocusPane};
    use crate::model::SessionSurface;
    use crate::pty::PtyClient;
    use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
    use dux_core::ids::{TabId, TabIdRef};
    use std::fmt::Write as _;

    /// Minimizing (Ctrl-g) while scrolled back must snap the PTY to the live
    /// edge. Scrolling back moves the display offset, and the terminal library
    /// holds that view still as new lines arrive, so an offset left behind on
    /// exit froze the minimized pane on stale content (the grid kept updating,
    /// but nothing new was VISIBLE until a later scroll walked the offset back
    /// to the bottom). Entering interactive mode already snaps to the live
    /// edge, so exiting must too.
    #[test]
    fn exit_interactive_while_scrolled_back_snaps_to_the_live_edge() {
        let mut app = test_app(default_bindings());
        // The terminal's echo is the only output, so once its last line shows
        // nothing more arrives to move a scrolled-back view.
        let client = crate::pty::PtyClient::spawn(
            "sh",
            &["-c".to_string(), "cat >/dev/null".to_string()],
            std::path::Path::new("."),
            10,
            40,
            1000,
        )
        .expect("spawn pty");
        // Fill enough history that scrolling back 20 rows is possible.
        let mut fill = String::new();
        for i in 0..60 {
            let _ = writeln!(fill, "line {i}");
        }
        client.write_bytes(fill.as_bytes()).expect("write fill");
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(8);
        while !viewport_contains(&client, "line 59") {
            assert!(std::time::Instant::now() < deadline, "fill never echoed");
            std::thread::sleep(std::time::Duration::from_millis(10));
        }
        app.engine
            .providers
            .insert(TabId::new("session-1-slot"), client);
        app.focus = FocusPane::Center;
        app.center_mode = CenterMode::Agent;
        app.input_target = InputTarget::Agent;
        app.fullscreen_overlay = FullscreenOverlay::Agent;

        // The user wheel-scrolled up to read history: the view stops tracking
        // the live edge.
        let provider = app
            .engine
            .providers
            .get(TabIdRef::new("session-1-slot"))
            .expect("provider");
        provider.set_scrollback(20);
        assert_eq!(provider.scrollback_offset(), 20, "scrolled back");

        app.exit_interactive_mode();

        let provider = app
            .engine
            .providers
            .get(TabIdRef::new("session-1-slot"))
            .expect("provider");
        assert_eq!(
            provider.scrollback_offset(),
            0,
            "exiting interactive mode must snap the PTY to the live edge"
        );
        // And the view must be tracking the live edge again, which is what
        // `viewport_contains` measures: it reads the offset-relative snapshot,
        // so it only sees the marker if the pane is showing the bottom.
        provider
            .write_bytes(b"marker-after-exit\n")
            .expect("write marker");
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(8);
        while !viewport_contains(
            app.engine
                .providers
                .get(TabIdRef::new("session-1-slot"))
                .expect("provider"),
            "marker-after-exit",
        ) {
            assert!(
                std::time::Instant::now() < deadline,
                "new PTY output never became visible in the minimized pane: \
                 the scrollback offset was left behind on exit"
            );
            std::thread::sleep(std::time::Duration::from_millis(10));
        }
    }

    /// Minimizing promises typing only while the pane still TYPES: with a
    /// live provider the message says keystrokes keep reaching the agent.
    #[test]
    fn exit_interactive_message_promises_typing_while_the_pane_types() {
        let mut app = test_app(default_bindings());
        let slot_tab = app.engine.sessions[0].slot_tab_id().to_string();
        app.engine.providers.insert(
            TabId::new(slot_tab.clone()),
            PtyClient::spawn(
                "sh",
                &["-c".to_string(), "printf ready; sleep 30".to_string()],
                std::path::Path::new("."),
                10,
                10,
                100,
            )
            .expect("spawn pty"),
        );
        app.focus = FocusPane::Center;
        app.center_mode = CenterMode::Agent;
        app.input_target = InputTarget::Agent;
        app.session_surface = SessionSurface::Agent;
        app.fullscreen_overlay = FullscreenOverlay::Agent;

        app.exit_interactive_mode();

        assert!(app.center_typeable(), "test setup: pane must be typeable");
        assert!(
            app.status
                .message()
                .contains("typing still reaches the agent"),
            "a typeable pane's minimize message promises typing; got {:?}",
            app.status.message()
        );
    }

    /// When the provider died in the same breath as the minimize there is
    /// nothing to type into, and the message must not claim otherwise
    /// (matching the `close_top_overlay` twin's truthfulness rule).
    #[test]
    fn exit_interactive_message_does_not_promise_typing_without_a_live_pty() {
        let mut app = test_app(default_bindings());
        // No provider: the pane minimizes onto a dormant surface.
        app.focus = FocusPane::Center;
        app.center_mode = CenterMode::Agent;
        app.input_target = InputTarget::Agent;
        app.session_surface = SessionSurface::Agent;
        app.fullscreen_overlay = FullscreenOverlay::Agent;

        app.exit_interactive_mode();

        assert!(!app.center_typeable());
        assert!(
            !app.status.message().contains("typing still reaches"),
            "a dead pane's minimize message must not promise typing; got {:?}",
            app.status.message()
        );
        assert!(
            app.status.message().contains("Minimized the agent pane"),
            "the message still names the minimize; got {:?}",
            app.status.message()
        );
    }

    /// The Center-scope tab keys are reachable straight after minimizing.
    ///
    /// This is the concrete cost of the old focus jump: the tab keys are
    /// Center-scope, so landing on the sidebar meant neither the Ctrl arrows
    /// nor the plain ones did anything until you Tab-ed back.
    #[test]
    fn a_tab_key_works_immediately_after_minimizing_an_agent() {
        let mut app = test_app(default_bindings());
        let session_id = app.engine.sessions[0].id.clone();
        seed_input_tab(&mut app, &session_id, "tab-2", "claude", 1);
        app.center_mode = CenterMode::Agent;
        app.focus = FocusPane::Center;
        app.input_target = InputTarget::Agent;
        app.session_surface = SessionSurface::Agent;
        app.fullscreen_overlay = FullscreenOverlay::Agent;

        app.exit_interactive_mode();
        app.handle_key(KeyEvent::new(KeyCode::Right, KeyModifiers::CONTROL))
            .expect("handle arrow");

        assert_eq!(
            app.focused_tab_id(&session_id),
            "tab-2",
            "the tab key must land without a detour through the sidebar"
        );
    }

    #[test]
    fn loading_phase_exit_interactive_single_byte_binding() {
        let mut app = loading_phase_app();

        // Default ToggleFullscreen is Ctrl-g (0x07).
        assert!(
            app.scan_loading_phase(&[0x07]),
            "scan_loading_phase must detect Ctrl-g"
        );
        assert_eq!(app.input_target, InputTarget::None);
        assert_eq!(app.fullscreen_overlay, FullscreenOverlay::None);
    }

    #[test]
    fn loading_phase_exit_interactive_multi_byte_binding() {
        // Rebind ToggleFullscreen to Home (ESC [ H), a multi-byte sequence.
        let bindings = bindings_with_overrides(&[(Action::ToggleFullscreen, &["home"])]);
        let mut app = test_app(bindings);

        let result = app.interactive_patterns.match_sequence(&[0x1b, b'[', b'H']);
        assert_eq!(
            result.map(|(a, _)| a),
            Some(Action::ToggleFullscreen),
            "ESC [ H must resolve to ToggleFullscreen in interactive patterns"
        );

        app.input_target = InputTarget::Agent;
        app.fullscreen_overlay = FullscreenOverlay::Agent;
        app.session_surface = SessionSurface::Agent;

        assert!(
            app.scan_loading_phase(b"\x1b[H"),
            "scan_loading_phase must detect a multi-byte ToggleFullscreen"
        );
        assert_eq!(app.input_target, InputTarget::None);
        assert_eq!(app.fullscreen_overlay, FullscreenOverlay::None);

        // The default toggle sent as a Kitty key leaves fullscreen too, and its
        // release does not.
        let mut app = test_app(default_bindings());
        app.set_extended_keys(crate::keybindings::ExtendedKeys::On);
        app.input_target = InputTarget::Agent;
        app.fullscreen_overlay = FullscreenOverlay::Agent;
        app.session_surface = SessionSurface::Agent;
        assert!(
            !app.scan_loading_phase(b"\x1b[103;5:3u"),
            "a release is not the toggle"
        );
        assert!(app.scan_loading_phase(b"\x1b[103;5u"));
        assert_eq!(app.input_target, InputTarget::None);
    }

    #[test]
    fn loading_phase_exit_interactive_fragmented_across_reads() {
        // Rebind ToggleFullscreen to Home (ESC [ H), a multi-byte sequence.
        let bindings = bindings_with_overrides(&[(Action::ToggleFullscreen, &["home"])]);
        let mut app = test_app(bindings);
        app.input_target = InputTarget::Agent;
        app.fullscreen_overlay = FullscreenOverlay::Agent;
        app.session_surface = SessionSurface::Agent;

        // First "read" delivers only the ESC byte, not a complete sequence.
        assert!(
            !app.scan_loading_phase(&[0x1b]),
            "incomplete sequence must not trigger exit"
        );
        assert_eq!(
            app.input_target,
            InputTarget::Agent,
            "should still be in interactive mode"
        );

        // Second "read" delivers the rest of the sequence.
        assert!(
            app.scan_loading_phase(b"[H"),
            "completed sequence across reads must trigger exit"
        );
        assert_eq!(app.input_target, InputTarget::None);
        assert_eq!(app.fullscreen_overlay, FullscreenOverlay::None);
    }

    #[test]
    fn loading_phase_ignores_non_exit_input() {
        let mut app = loading_phase_app();

        assert!(
            !app.scan_loading_phase(b"hello"),
            "regular input must not trigger exit"
        );
        assert_eq!(app.input_target, InputTarget::Agent);
        assert_eq!(app.fullscreen_overlay, FullscreenOverlay::Agent);
    }

    #[test]
    fn loading_phase_toggle_after_a_long_read_still_exits() {
        let mut app = loading_phase_app();

        let mut filler: Vec<u8> = vec![b'x'; 4095];
        filler.push(0x07);
        assert!(
            app.scan_loading_phase(&filler),
            "Ctrl-g at the tail of a long read must still trigger exit"
        );
        assert_eq!(app.input_target, InputTarget::None);
        assert_eq!(app.fullscreen_overlay, FullscreenOverlay::None);
    }

    // ── Loading-phase mouse click-outside tests ─────────────────────

    #[test]
    fn loading_phase_click_outside_overlay_exits_interactive_mode() {
        let mut app = loading_phase_app();
        install_mouse_layout(&mut app);

        // Click at (1,1) which is inside the left pane, outside focused_term
        // (focused_term starts at x=21). SGR coords are 1-based, so (2,2).
        assert!(
            app.scan_loading_phase(&sgr_mouse_down(2, 2)),
            "left-click outside overlay must trigger exit during loading"
        );
        assert_eq!(app.input_target, InputTarget::None);
        assert_eq!(app.fullscreen_overlay, FullscreenOverlay::None);
    }

    #[test]
    fn loading_phase_click_inside_overlay_stays_in_interactive_mode() {
        let mut app = loading_phase_app();
        install_mouse_layout(&mut app);

        // Click at (30, 5) which is inside focused_term (x=21..76, y=1..17).
        // SGR coords are 1-based so (31, 6).
        assert!(
            !app.scan_loading_phase(&sgr_mouse_down(31, 6)),
            "left-click inside overlay must not trigger exit during loading"
        );
        assert_eq!(app.input_target, InputTarget::Agent);
        assert_eq!(app.fullscreen_overlay, FullscreenOverlay::Agent);
    }

    #[test]
    fn loading_phase_right_click_outside_overlay_does_not_exit() {
        let mut app = loading_phase_app();
        install_mouse_layout(&mut app);

        // Right-click outside the overlay. SGR button 2 = right button.
        // Format: ESC [ < 2 ; cx ; cy M
        assert!(
            !app.scan_loading_phase(b"\x1b[<2;2;2M"),
            "right-click must not trigger exit during loading"
        );
        assert_eq!(app.input_target, InputTarget::Agent);
        assert_eq!(app.fullscreen_overlay, FullscreenOverlay::Agent);
    }

    #[test]
    fn loading_phase_scroll_outside_overlay_does_not_exit() {
        let mut app = loading_phase_app();
        install_mouse_layout(&mut app);

        // Scroll-up outside the overlay. SGR button 64 = scroll up.
        // Format: ESC [ < 64 ; cx ; cy M
        assert!(
            !app.scan_loading_phase(b"\x1b[<64;2;2M"),
            "scroll events must not trigger exit during loading"
        );
        assert_eq!(app.input_target, InputTarget::Agent);
        assert_eq!(app.fullscreen_overlay, FullscreenOverlay::Agent);
    }

    #[test]
    fn loading_phase_click_outside_without_mouse_layout_exits() {
        let mut app = loading_phase_app();
        // No mouse layout installed, so focused_term is None.
        assert!(
            app.scan_loading_phase(&sgr_mouse_down(50, 10)),
            "left-click must exit when focused_term rect is not set"
        );
        assert_eq!(app.input_target, InputTarget::None);
        assert_eq!(app.fullscreen_overlay, FullscreenOverlay::None);
    }

    #[test]
    fn loading_phase_click_outside_terminal_overlay_exits() {
        let mut app = test_app(default_bindings());
        app.input_target = InputTarget::Terminal;
        app.fullscreen_overlay = FullscreenOverlay::Terminal;
        app.session_surface = SessionSurface::Terminal;
        app.focus = FocusPane::Center;
        install_mouse_layout(&mut app);

        // Click outside focused_term (which also covers terminal overlays).
        assert!(
            app.scan_loading_phase(&sgr_mouse_down(2, 2)),
            "left-click outside must exit terminal interactive mode during loading"
        );
        assert_eq!(app.input_target, InputTarget::None);
        assert_eq!(app.fullscreen_overlay, FullscreenOverlay::None);
        assert_eq!(
            app.focus,
            FocusPane::Center,
            "closing the overlay keeps focus on the terminal that was typed into"
        );
    }

    // ---------------------------------------------------------------
    // Double-click detection: item-scoped
    // ---------------------------------------------------------------

    #[test]
    fn focus_event_during_loading_phase_updates_state() {
        let mut app = test_app(default_bindings());
        app.input_target = InputTarget::Agent;
        // Mirror the existing loading-phase tests: bytes suppressed from
        // forwarding are fed through the shared raw_input_parser (the same
        // parser instance the interactive path uses), then scanned.
        let sequences = app.raw_input_parser.feed_sequences(b"\x1b[O");

        app.scan_loading_phase_focus(&sequences);

        assert!(
            !app.terminal_focus
                .should_stamp_viewed(std::time::Instant::now(), std::time::Duration::from_secs(3)),
            "a focus-out arriving during loading must still be observed"
        );
        assert!(
            app.engine.pty_input.is_empty(),
            "loading-phase focus scanning forwards nothing"
        );
    }

    #[test]
    fn loading_phase_focus_scan_applies_bare_focus_gained() {
        let mut app = test_app(default_bindings());
        app.input_target = InputTarget::Agent;
        app.terminal_focus.on_focus_lost();

        // A bare focus-in report (not inside a bracketed paste) must still be
        // observed during the loading phase.
        let sequences = app.raw_input_parser.feed_sequences(b"\x1b[I");
        app.scan_loading_phase_focus(&sequences);

        assert!(
            app.terminal_focus
                .should_stamp_viewed(std::time::Instant::now(), std::time::Duration::ZERO),
            "a bare focus-in report during loading must resume stamping"
        );
    }

    #[test]
    fn loading_phase_fragmented_focus_report_completes_pending_esc() {
        let mut app = test_app(default_bindings());
        app.input_target = InputTarget::Agent;
        app.terminal_focus.on_focus_lost();

        assert!(!app.scan_loading_phase(b"\x1b"));
        assert_eq!(app.raw_input_buf, b"\x1b");
        assert!(!app.scan_loading_phase(b"[I"));

        assert_eq!(app.raw_input_buf, Vec::<u8>::new());
        assert!(
            app.terminal_focus
                .should_stamp_viewed(std::time::Instant::now(), std::time::Duration::ZERO)
        );
    }

    #[test]
    fn loading_phase_focus_scan_exempts_bracketed_paste_content() {
        let mut app = test_app(default_bindings());
        app.input_target = InputTarget::Agent;
        app.terminal_focus.on_focus_lost();

        // A paste whose content contains a literal ESC[I must not be
        // reinterpreted as a real focus report during the loading phase,
        // mirroring the interactive path's bracket-paste exemption.
        let mut input = Vec::new();
        input.extend_from_slice(crate::raw_input::BRACKET_PASTE_START);
        input.extend_from_slice(b"\x1b[I");
        input.extend_from_slice(crate::raw_input::BRACKET_PASTE_END);

        let sequences = app.raw_input_parser.feed_sequences(&input);
        app.scan_loading_phase_focus(&sequences);

        assert!(
            !app.terminal_focus
                .should_stamp_viewed(std::time::Instant::now(), std::time::Duration::from_secs(3)),
            "a literal ESC[I inside a loading-phase paste must not resume focus stamping"
        );
    }

    #[test]
    fn loading_phase_scan_observes_focus_before_exit_early_return() {
        let mut app = loading_phase_app();
        app.terminal_focus.on_focus_lost();

        // A single read bundles a focus-in report together with the
        // ToggleFullscreen trigger (Ctrl-g). The exit scan returns early on a
        // match; the bundled focus report must still be observed rather than
        // dropped by that early return.
        let mut input = Vec::new();
        input.extend_from_slice(b"\x1b[I");
        input.push(0x07);

        let exited = app.scan_loading_phase(&input);

        assert!(
            exited,
            "the ToggleFullscreen trigger in the bundled read must still fire"
        );
        assert!(
            app.terminal_focus
                .should_stamp_viewed(std::time::Instant::now(), std::time::Duration::ZERO),
            "a focus-in report bundled with an exit trigger in the same read must not be dropped"
        );
    }

    /// A test app whose agent terminal is loading: the state the loading-phase
    /// scans start from.
    fn loading_phase_app() -> App {
        let mut app = test_app(default_bindings());
        app.input_target = InputTarget::Agent;
        app.fullscreen_overlay = FullscreenOverlay::Agent;
        app.session_surface = SessionSurface::Agent;
        app
    }

    fn viewport_contains(client: &crate::pty::PtyClient, needle: &str) -> bool {
        let snap = client.snapshot();
        let mut rows: Vec<String> = vec![String::new(); usize::from(snap.rows)];
        for cell in &snap.cells {
            if let Some(row) = rows.get_mut(usize::from(cell.row)) {
                row.push_str(&cell.symbol);
            }
        }
        rows.iter().any(|r| r.contains(needle))
    }
    /// Minimizing an agent leaves focus on the pane you were in.
    ///
    /// Jumping to the sidebar made the Center-scope tab keys dead the instant
    /// you minimized, with nothing on screen explaining why.
    #[test]
    fn exit_interactive_from_a_multi_tab_agent_keeps_focus_on_the_agent_pane() {
        let mut app = test_app(default_bindings());
        let session_id = app.engine.sessions[0].id.clone();
        seed_input_tab(&mut app, &session_id, "tab-2", "claude", 1);
        app.focus = FocusPane::Center;
        app.input_target = InputTarget::Agent;
        app.session_surface = SessionSurface::Agent;
        app.fullscreen_overlay = FullscreenOverlay::Agent;

        app.process_raw_input_bytes(&[0x07]);

        assert_eq!(app.input_target, InputTarget::None);
        assert_eq!(app.fullscreen_overlay, FullscreenOverlay::None);
        assert_eq!(app.session_surface, SessionSurface::Agent);
        assert_eq!(
            app.focus,
            FocusPane::Center,
            "minimizing must not move focus off the pane the user was in"
        );
    }

    /// A SINGLE-tab agent stays on the Center pane too. The old single-tab
    /// return-to-Projects rationale (nothing to switch between, so the pane
    /// bought nothing) is obsolete: the minimized pane is now TYPEABLE, so
    /// leaving focus on it is what keeps keystrokes reaching the agent,
    /// whatever the tab count and however the strip is configured to render.
    #[test]
    fn exit_interactive_from_a_single_tab_agent_keeps_focus_on_the_center_pane() {
        let mut app = test_app(default_bindings());
        app.engine.config.ui.always_show_tab_strip = true;
        let session_id = app.engine.sessions[0].id.clone();
        assert_eq!(
            app.session_tab_ids(&session_id).len(),
            1,
            "the fixture must be a single-tab agent or this proves nothing"
        );
        app.focus = FocusPane::Center;
        app.input_target = InputTarget::Agent;
        app.session_surface = SessionSurface::Agent;
        app.fullscreen_overlay = FullscreenOverlay::Agent;

        app.process_raw_input_bytes(&[0x07]);

        assert_eq!(
            app.focus,
            FocusPane::Center,
            "minimizing must land on the typeable center pane regardless of tab count"
        );
    }

    /// An App with a live PTY in fullscreen interactive agent mode and a mouse
    /// layout, for the click-outside-overlay tests.
    fn app_with_interactive_agent_pty() -> App {
        let mut app = test_app(default_bindings());
        let slot_tab = app.engine.sessions[0].slot_tab_id().to_string();

        let args = vec!["-c".to_string(), "sleep 5".to_string()];
        let client = PtyClient::spawn("sh", &args, std::path::Path::new("."), 5, 40, 100)
            .expect("spawn pty");
        app.engine
            .providers
            .insert(TabId::new(slot_tab.clone()), client);

        app.input_target = InputTarget::Agent;
        app.session_surface = SessionSurface::Agent;
        app.fullscreen_overlay = FullscreenOverlay::Agent;
        app.set_focused_pty_size((5, 40));
        install_mouse_layout(&mut app);
        app
    }

    #[test]
    fn click_outside_fullscreen_agent_exits_interactive_mode() {
        let mut app = app_with_interactive_agent_pty();
        assert_eq!(app.input_target, InputTarget::Agent);
        assert_eq!(app.fullscreen_overlay, FullscreenOverlay::Agent);

        // Click at (1,1) which is inside the left pane, outside focused_term
        // (focused_term starts at x=21). SGR coords are 1-based.
        let bytes = sgr_mouse_down(2, 2);
        let result = app.process_raw_input_bytes(&bytes);
        assert!(!result);
        assert_eq!(
            app.input_target,
            InputTarget::None,
            "clicking outside overlay must exit interactive mode"
        );
        assert_eq!(
            app.fullscreen_overlay,
            FullscreenOverlay::None,
            "clicking outside overlay must dismiss fullscreen"
        );
    }

    #[test]
    fn click_inside_fullscreen_agent_stays_in_interactive_mode() {
        let mut app = app_with_interactive_agent_pty();
        assert_eq!(app.input_target, InputTarget::Agent);

        // Click at (30, 5) which is inside focused_term (x=21..76, y=1..17).
        // SGR coords are 1-based so (31, 6).
        let bytes = sgr_mouse_down(31, 6);
        let result = app.process_raw_input_bytes(&bytes);
        assert!(!result);
        assert_eq!(
            app.input_target,
            InputTarget::Agent,
            "clicking inside overlay must stay in interactive mode"
        );
        assert_eq!(
            app.fullscreen_overlay,
            FullscreenOverlay::Agent,
            "clicking inside overlay must keep fullscreen"
        );
    }

    #[test]
    fn click_outside_fullscreen_terminal_exits_interactive_mode() {
        let mut app = app_with_interactive_agent_pty();
        // Switch to terminal interactive mode.
        app.input_target = InputTarget::Terminal;
        app.fullscreen_overlay = FullscreenOverlay::Terminal;
        app.session_surface = SessionSurface::Terminal;

        let bytes = sgr_mouse_down(2, 2);
        let result = app.process_raw_input_bytes(&bytes);
        assert!(!result);
        assert_eq!(
            app.input_target,
            InputTarget::None,
            "clicking outside overlay must exit terminal interactive mode"
        );
        assert_eq!(
            app.fullscreen_overlay,
            FullscreenOverlay::None,
            "clicking outside overlay must dismiss terminal fullscreen"
        );
    }

    #[test]
    fn click_outside_fullscreen_terminal_keeps_focus_on_the_center_pane() {
        let mut app = app_with_interactive_agent_pty();
        app.input_target = InputTarget::Terminal;
        app.fullscreen_overlay = FullscreenOverlay::Terminal;
        app.session_surface = SessionSurface::Terminal;
        app.focus = FocusPane::Center;

        let bytes = sgr_mouse_down(2, 2);
        let result = app.process_raw_input_bytes(&bytes);
        assert!(!result);
        assert_eq!(app.input_target, InputTarget::None);
        assert_eq!(app.fullscreen_overlay, FullscreenOverlay::None);
        assert_eq!(
            app.focus,
            FocusPane::Center,
            "closing the overlay keeps focus on the terminal that was typed into"
        );
    }

    #[test]
    fn scrolled_back_allows_click_outside_exit() {
        // Use the scrolled-back helper (which prints enough lines to create
        // history) and install a mouse layout so click-outside detection works.
        let mut app = app_with_scrolled_back_pty();
        install_mouse_layout(&mut app);
        assert_eq!(app.input_target, InputTarget::Agent);
        assert_eq!(app.fullscreen_overlay, FullscreenOverlay::Agent);
        assert!(
            app.selected_terminal_surface_client()
                .unwrap()
                .scrollback_offset()
                > 0,
            "test setup: should be scrolled back"
        );

        let bytes = sgr_mouse_down(2, 2);
        let result = app.process_raw_input_bytes(&bytes);
        assert!(!result);
        assert_eq!(
            app.input_target,
            InputTarget::None,
            "clicking outside overlay must exit interactive mode even when scrolled back"
        );
        assert_eq!(
            app.fullscreen_overlay,
            FullscreenOverlay::None,
            "clicking outside overlay must dismiss fullscreen even when scrolled back"
        );
    }
}
