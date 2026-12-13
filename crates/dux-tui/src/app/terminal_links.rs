//! Clicking a link in terminal output: the press decision, the click held
//! until its release, the opener, and the OSC 8 report the child sees.

use super::MouseReporting;
use super::{App, CenterMode, FullscreenOverlay};
use crossterm::event::{KeyModifiers, MouseButton, MouseEvent, MouseEventKind};

/// What one mouse press over the terminal grid means, given the cell's OSC 8
/// link. Shared by `handle_mouse` and the raw path; twin of the web's `linkPressAction`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum TerminalPressAction {
    /// dux took an interest: the decision says what to withhold from the child and
    /// whether the release may open; nothing opens at press time.
    Link(LinkPressDecision),
    /// The hatch: forward the press to a mouse-tracking child as a plain click and
    /// open nothing. Ctrl here, matching the web's Cmd-or-Ctrl.
    ForwardPlainClick,
    /// Nothing link-shaped happened: today's behavior decides what this press
    /// means (forward it, start a selection, or just move focus).
    Unclaimed,
}

/// The two different answers a link press produces: a swallowed press must stay
/// swallowed, and a press dux may act on is not always one it swallowed.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct LinkPressDecision {
    /// The address under the pressed cell.
    pub(crate) uri: String,
    /// Withhold the press, its drag and its release from the child; only while the
    /// child tracks the mouse, or the user loses a drag-selection on a URL.
    pub(crate) suppress: bool,
    /// Eligible to open when the button comes back up; ask
    /// [`link_release_opens`] then for the final answer.
    pub(crate) open: bool,
}

/// Decide what a press means from the resolved link under the cell (`None` when
/// there is none or hyperlinks are off) and whether the child tracks the mouse.
/// Shift is absent here: it forces a local selection and must never open a tab.
pub(crate) fn decide_terminal_press(
    kind: MouseEventKind,
    modifiers: KeyModifiers,
    link_uri: Option<&str>,
    mouse_reporting: MouseReporting,
) -> TerminalPressAction {
    if !matches!(kind, MouseEventKind::Down(MouseButton::Left)) {
        return TerminalPressAction::Unclaimed;
    }
    let Some(uri) = link_uri else {
        return TerminalPressAction::Unclaimed;
    };
    if mouse_reporting == MouseReporting::Off {
        // Nothing reaches a child that never asked for the mouse, so nothing is
        // withheld: only the release can open, and Ctrl has no child to forward to.
        if !(modifiers.is_empty() || modifiers == KeyModifiers::CONTROL) {
            return TerminalPressAction::Unclaimed;
        }
        return TerminalPressAction::Link(LinkPressDecision {
            uri: uri.to_string(),
            suppress: false,
            open: true,
        });
    }
    if modifiers.is_empty() {
        return TerminalPressAction::Link(LinkPressDecision {
            uri: uri.to_string(),
            suppress: true,
            open: true,
        });
    }
    if modifiers == KeyModifiers::CONTROL {
        return TerminalPressAction::ForwardPlainClick;
    }
    TerminalPressAction::Unclaimed
}

/// Whether a press opens its address on release: a same-cell click, or a gesture
/// that stayed on the link it started on.
pub(crate) fn link_release_opens(
    travel_cells: u16,
    release_uri: Option<&str>,
    pressed_uri: &str,
) -> bool {
    // A cell is the finest resolution SGR reports, so "the pointer did not
    // travel" is exactly "the same cell".
    if travel_cells == 0 {
        return true;
    }
    release_uri == Some(pressed_uri)
}

/// SGR button code for a pressed/released mouse button: 0 left, 1 middle,
/// 2 right (xterm's encoding; motion adds bit 32 at the call site).
pub(super) fn sgr_button_code(button: MouseButton) -> u16 {
    match button {
        MouseButton::Left => 0,
        MouseButton::Middle => 1,
        MouseButton::Right => 2,
    }
}

impl App {
    /// Answer one mouse event against a pending link press, swallowing it from the
    /// child and the ordinary arms; a release in the same cell is where it opens.
    pub(super) fn handle_pending_link_mouse(&mut self, mouse: MouseEvent) -> bool {
        let Some(pending) = self.pending_link_click.clone() else {
            return false;
        };
        if pending.surface != self.selected_terminal_surface_id() {
            self.pending_link_click = None;
            return false;
        }
        match mouse.kind {
            MouseEventKind::Up(button) if button == pending.button => {
                self.pending_link_click = None;
                let travel = mouse
                    .column
                    .abs_diff(pending.column)
                    .max(mouse.row.abs_diff(pending.row));
                let release_uri = self
                    .link_at_screen_point(mouse.column, mouse.row)
                    .map(str::to_string);
                if pending.open && link_release_opens(travel, release_uri.as_deref(), &pending.uri)
                {
                    self.open_link_from_grid(pending.uri, mouse.column, mouse.row);
                }
                pending.suppress
            }
            MouseEventKind::Drag(button) if button == pending.button => pending.suppress,
            MouseEventKind::Down(_) => {
                self.pending_link_click = None;
                false
            }
            _ => false,
        }
    }

    /// A press over the windowed agent grid, asked the link question first;
    /// `false` leaves it to focus, double-click bookkeeping and forwarding.
    pub(super) fn handle_center_link_press(&mut self, mouse: MouseEvent) -> bool {
        if !matches!(self.fullscreen_overlay, FullscreenOverlay::None)
            || !matches!(self.center_mode, CenterMode::Agent)
            || self.macro_bar.is_some()
            || self.resize_mode
        {
            return false;
        }
        let link = self
            .link_at_screen_point(mouse.column, mouse.row)
            .map(str::to_string);
        let child_wants_mouse = if self
            .selected_terminal_surface_client()
            .is_some_and(dux_core::pty::PtyClient::has_mouse_mode)
        {
            MouseReporting::On
        } else {
            MouseReporting::Off
        };
        match decide_terminal_press(
            mouse.kind,
            mouse.modifiers,
            link.as_deref(),
            child_wants_mouse,
        ) {
            TerminalPressAction::Link(decision) => {
                let suppress = decision.suppress;
                self.note_link_press(decision, mouse);
                suppress
            }
            TerminalPressAction::ForwardPlainClick => {
                // Claimed whether or not the forward gates let it through, so a
                // refused hatch press goes nowhere rather than falling back to focus.
                self.begin_center_mouse_forward_ignoring_modifiers(mouse);
                true
            }
            TerminalPressAction::Unclaimed => false,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    use crate::app::test_support::*;
    use crate::app::{
        FocusPane, InputTarget, PromptState, TermGridPos, TerminalSelection, TextInput,
    };
    use crossterm::event::{KeyCode, KeyEvent, MouseButton, MouseEventKind};
    use tempfile::tempdir;

    /// A plain click on a linked cell is dux's: the address opens on the
    /// machine running dux, and NEITHER the press nor its release reaches the
    /// child, even though the child has mouse reporting on and would otherwise
    /// have been handed both. The open happens on the RELEASE, matching the
    /// web: a press alone is not yet a click.
    #[test]
    fn windowed_click_on_a_linked_cell_opens_it_and_the_child_sees_nothing() {
        let mut app = test_app(default_bindings());
        install_mouse_forward_child(&mut app, "\\033[?1000h");
        let rx = recording_opener(&mut app);
        // focused_term is (21,1,55,16), so screen (30,5) is grid cell (9,4).
        install_linked_cell(&mut app, 4, 9, "P", "https://example.com/pr/1");

        app.handle_mouse(mouse(MouseEventKind::Down(MouseButton::Left), 30, 5));
        assert!(
            app.pending_link_click.is_some(),
            "the press decides; the record is what carries that decision"
        );
        nothing_opened(&rx);
        assert_eq!(
            app.center_mouse_forward, None,
            "a withheld press arms no forwarding drag"
        );

        app.handle_mouse(mouse(MouseEventKind::Up(MouseButton::Left), 30, 5));
        assert_eq!(opened_url(&rx), "https://example.com/pr/1");

        std::thread::sleep(std::time::Duration::from_millis(300));
        let rendered = forwarded_echo(&app);
        assert!(
            !rendered.contains("[<"),
            "neither half of a withheld link click may reach the child; got {rendered:?}"
        );
        assert!(
            app.pending_link_click.is_none(),
            "the release spends the record"
        );

        let message = wait_for_status(&mut app, "Opened ");
        assert!(
            status_chip_names(&app, "the opened link")
                .contains(&"https://example.com/pr/1".to_string()),
            "the address is a chip: {message}"
        );
    }

    /// A press on a link and a release somewhere else is a drag, not a click,
    /// and opens nothing. Both halves are still withheld from the child: the
    /// press already decided that.
    #[test]
    fn a_press_on_a_link_released_elsewhere_opens_nothing() {
        let mut app = test_app(default_bindings());
        install_mouse_forward_child(&mut app, "\\033[?1000h");
        let rx = recording_opener(&mut app);
        install_linked_cell(&mut app, 4, 9, "P", "https://example.com/pr/1");

        app.handle_mouse(mouse(MouseEventKind::Down(MouseButton::Left), 30, 5));
        app.handle_mouse(mouse(MouseEventKind::Drag(MouseButton::Left), 40, 8));
        app.handle_mouse(mouse(MouseEventKind::Up(MouseButton::Left), 40, 8));

        nothing_opened(&rx);
        let rendered = forwarded_echo(&app);
        assert!(
            !rendered.contains("[<"),
            "the whole withheld gesture stays away from the child; got {rendered:?}"
        );
    }

    /// A gesture that travelled but stayed on the same link is still a click:
    /// a long URL wraps across cells, and a few cells of drift along it must
    /// not cost the user the open.
    #[test]
    fn a_gesture_that_stays_on_the_same_link_still_opens_it() {
        let mut app = test_app(default_bindings());
        install_mouse_forward_child(&mut app, "\\033[?1000h");
        let rx = recording_opener(&mut app);
        install_linked_cells(
            &mut app,
            "https://example.com/a/very/long/address",
            &[(4, 9, "P"), (4, 10, "R"), (4, 11, "1")],
        );

        app.handle_mouse(mouse(MouseEventKind::Down(MouseButton::Left), 30, 5));
        app.handle_mouse(mouse(MouseEventKind::Up(MouseButton::Left), 32, 5));

        assert_eq!(opened_url(&rx), "https://example.com/a/very/long/address");
    }

    /// With no child tracking the mouse there is nothing to withhold, so the
    /// press keeps its ordinary meaning and a drag that starts on a link
    /// becomes dux's own text selection. That is how a user still selects a URL
    /// to copy, and the gesture opens nothing.
    #[test]
    fn a_drag_from_a_link_selects_and_opens_nothing_without_mouse_tracking() {
        let mut app = test_app(default_bindings());
        install_mouse_forward_child(&mut app, "");
        app.input_target = InputTarget::Agent;
        app.fullscreen_overlay = FullscreenOverlay::Agent;
        let rx = recording_opener(&mut app);
        install_linked_cell(&mut app, 4, 9, "P", "https://example.com/pr/1");

        app.process_raw_input_bytes(b"\x1b[<0;31;6M");
        assert!(
            app.pending_link_click
                .as_ref()
                .is_some_and(|pending| !pending.suppress),
            "with tracking off the press is noted but never withheld"
        );
        assert!(
            app.terminal_selection.is_some(),
            "the press must still start dux's own selection"
        );

        app.process_raw_input_bytes(b"\x1b[<32;41;9M");
        let dragged = app
            .terminal_selection
            .clone()
            .expect("the drag must extend dux's own selection");
        assert_ne!(
            dragged.anchor, dragged.end,
            "a drag that reached the selection covers more than the cell it started on"
        );

        app.process_raw_input_bytes(b"\x1b[<0;41;9m");

        nothing_opened(&rx);
    }

    /// The emulator drops the spacer cell after a wide glyph, so a press on the
    /// SECOND column of a two-column linked glyph has no cell of its own to
    /// find. The hit test is span-aware and resolves it to the glyph that
    /// starts one column to its left.
    #[test]
    fn a_press_on_the_second_column_of_a_wide_linked_glyph_still_opens_it() {
        let mut app = test_app(default_bindings());
        install_mouse_forward_child(&mut app, "\\033[?1000h");
        let rx = recording_opener(&mut app);
        install_linked_cell(&mut app, 4, 9, "漢", "https://example.com/wide");

        // Screen column 31 is grid column 10: the spacer half of the glyph.
        app.handle_mouse(mouse(MouseEventKind::Down(MouseButton::Left), 31, 5));
        app.handle_mouse(mouse(MouseEventKind::Up(MouseButton::Left), 31, 5));

        assert_eq!(opened_url(&rx), "https://example.com/wide");
    }

    /// A spent click is not half of a double click: the next press must not
    /// pair with it and maximize the pane.
    #[test]
    fn a_withheld_link_click_cannot_become_half_of_a_double_click() {
        let mut app = test_app(default_bindings());
        install_mouse_forward_child(&mut app, "\\033[?1000h");
        let rx = recording_opener(&mut app);
        install_linked_cell(&mut app, 4, 9, "P", "https://example.com/pr/1");

        app.handle_mouse(mouse(MouseEventKind::Down(MouseButton::Left), 30, 5));
        app.handle_mouse(mouse(MouseEventKind::Up(MouseButton::Left), 30, 5));
        assert_eq!(opened_url(&rx), "https://example.com/pr/1");

        // Two ordinary presses on an unlinked cell: those two are the only pair
        // on screen, and the first of them is a FIRST click.
        app.handle_mouse(mouse(MouseEventKind::Down(MouseButton::Left), 31, 5));
        assert_eq!(
            app.fullscreen_overlay,
            FullscreenOverlay::None,
            "the press after a spent link click is a first click, not a second"
        );
    }

    /// Double-clicking a URL is how a terminal selects a word, not a request
    /// for two browser tabs. The second click of the pair opens nothing.
    #[test]
    fn a_double_click_on_a_link_opens_it_once() {
        let mut app = test_app(default_bindings());
        install_mouse_forward_child(&mut app, "\\033[?1000h");
        let rx = recording_opener(&mut app);
        install_linked_cell(&mut app, 4, 9, "P", "https://example.com/pr/1");

        for _ in 0..2 {
            app.handle_mouse(mouse(MouseEventKind::Down(MouseButton::Left), 30, 5));
            app.handle_mouse(mouse(MouseEventKind::Up(MouseButton::Left), 30, 5));
        }

        assert_eq!(opened_url(&rx), "https://example.com/pr/1");
        nothing_opened(&rx);
    }

    /// A release that never arrives (the pointer left the window, the host ate
    /// it) must not strand the next click: a NEW press retires the record and
    /// is handled normally.
    #[test]
    fn a_missed_release_is_retired_by_the_next_press() {
        let mut app = test_app(default_bindings());
        install_mouse_forward_child(&mut app, "\\033[?1000h");
        let rx = recording_opener(&mut app);
        install_linked_cell(&mut app, 4, 9, "P", "https://example.com/pr/1");

        app.handle_mouse(mouse(MouseEventKind::Down(MouseButton::Left), 30, 5));
        assert!(app.pending_link_click.is_some());

        // No Up at all; the user presses again, on an ordinary cell.
        app.handle_mouse(mouse(MouseEventKind::Down(MouseButton::Left), 31, 5));

        assert!(
            app.pending_link_click.is_none(),
            "the stale record must be retired by the new press"
        );
        assert_eq!(
            app.center_mouse_forward,
            Some(0),
            "and the new press must be handled normally"
        );
        wait_for_forwarded_echo(&app, "[<0;11;5M");
        nothing_opened(&rx);
    }

    /// A launcher that cannot start says so, keyed, naming the address so the
    /// user can copy it by hand.
    #[test]
    fn a_failed_open_reports_the_address_and_what_to_do() {
        let mut app = test_app(default_bindings());
        app.url_opener =
            std::sync::Arc::new(|_url: &str| Err(anyhow::anyhow!("no such file or directory")));

        app.open_url_in_browser("https://example.com/pr/1", "Opened it.");
        assert!(
            app.status.message().contains("Opening"),
            "the busy must show while the launcher runs; got {:?}",
            app.status.message()
        );

        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(10);
        while std::time::Instant::now() < deadline {
            app.drain_events();
            if app.status.message().contains("Could not open") {
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(10));
        }
        let message = app.status.message().clone();
        assert!(
            message.contains("https://example.com/pr/1")
                && message.contains("no such file or directory")
                && message.contains("open it by hand"),
            "the failure must name the address, the error and the way out; got {message:?}"
        );
        assert!(
            status_chip_names(&app, "the failed open")
                .contains(&"https://example.com/pr/1".to_string()),
            "the address the user must copy by hand is a chip: {message:?}"
        );
    }

    #[test]
    fn the_press_decision_covers_every_case_the_two_paths_ask_about() {
        let link = Some("https://example.com");
        let withheld = TerminalPressAction::Link(LinkPressDecision {
            uri: "https://example.com".to_string(),
            suppress: true,
            open: true,
        });
        let passed_through = TerminalPressAction::Link(LinkPressDecision {
            uri: "https://example.com".to_string(),
            suppress: false,
            open: true,
        });

        assert_eq!(
            decide_terminal_press(
                MouseEventKind::Down(MouseButton::Left),
                KeyModifiers::empty(),
                link,
                super::MouseReporting::On
            ),
            withheld,
            "a plain press on a link is dux's, and a tracking child sees none of it"
        );
        assert_eq!(
            decide_terminal_press(
                MouseEventKind::Down(MouseButton::Left),
                KeyModifiers::empty(),
                link,
                super::MouseReporting::Off
            ),
            passed_through,
            "with tracking off there is nothing to withhold"
        );
        assert_eq!(
            decide_terminal_press(
                MouseEventKind::Down(MouseButton::Left),
                KeyModifiers::CONTROL,
                link,
                super::MouseReporting::On
            ),
            TerminalPressAction::ForwardPlainClick,
        );
        assert_eq!(
            decide_terminal_press(
                MouseEventKind::Down(MouseButton::Left),
                KeyModifiers::CONTROL,
                link,
                super::MouseReporting::Off
            ),
            passed_through,
            "with no app to hand the click to, the hatch chord opens like a plain click"
        );
        assert_eq!(
            decide_terminal_press(
                MouseEventKind::Down(MouseButton::Left),
                KeyModifiers::SHIFT,
                link,
                super::MouseReporting::On
            ),
            TerminalPressAction::Unclaimed,
            "Shift is the selection modifier and the host's own link gesture"
        );
        assert_eq!(
            decide_terminal_press(
                MouseEventKind::Down(MouseButton::Left),
                KeyModifiers::SHIFT,
                link,
                super::MouseReporting::Off
            ),
            TerminalPressAction::Unclaimed,
            "and it stays a selection with tracking off, where dux parts company with the web"
        );
        assert_eq!(
            decide_terminal_press(
                MouseEventKind::Down(MouseButton::Left),
                KeyModifiers::empty(),
                None,
                super::MouseReporting::On
            ),
            TerminalPressAction::Unclaimed,
        );
        for kind in [
            MouseEventKind::Up(MouseButton::Left),
            MouseEventKind::Down(MouseButton::Right),
            MouseEventKind::Down(MouseButton::Middle),
            MouseEventKind::Drag(MouseButton::Left),
            MouseEventKind::ScrollUp,
        ] {
            assert_eq!(
                decide_terminal_press(kind, KeyModifiers::empty(), link, super::MouseReporting::On),
                TerminalPressAction::Unclaimed,
                "only a left PRESS can start a link gesture; {kind:?} must not"
            );
        }
    }

    #[test]
    fn the_release_decision_is_a_click_or_a_drag_that_stayed_on_the_link() {
        assert!(
            link_release_opens(0, Some("https://example.com"), "https://example.com"),
            "press and release in the same cell is a click"
        );
        assert!(
            link_release_opens(0, None, "https://example.com"),
            "a cell the pointer never left is a click even where the lookup answers nothing"
        );
        assert!(
            link_release_opens(4, Some("https://example.com"), "https://example.com"),
            "a gesture along the same link is still that link's click"
        );
        assert!(
            !link_release_opens(4, Some("https://example.com/other"), "https://example.com"),
            "a gesture that ended on a different link opens neither"
        );
        assert!(
            !link_release_opens(1, None, "https://example.com"),
            "a gesture that ended off the link is a drag"
        );
    }

    /// In fullscreen the same rule applies through the raw mouse path: the
    /// press withholds, the release opens, and the child sees neither half.
    #[test]
    fn fullscreen_click_on_a_linked_cell_opens_it_and_the_child_sees_nothing() {
        let (mut app, rx) = interactive_link_app();

        app.process_raw_input_bytes(&sgr_press(0, 31, 6));
        nothing_opened(&rx);
        app.process_raw_input_bytes(b"\x1b[<0;31;6m");
        assert_eq!(opened_url(&rx), "https://example.com/pr/1");

        std::thread::sleep(std::time::Duration::from_millis(300));
        let rendered = forwarded_echo(&app);
        assert!(
            !rendered.contains("[<"),
            "neither half of a withheld link click may reach the child; got {rendered:?}"
        );
    }

    /// Shift in fullscreen keeps meaning dux's own selection, and never opens.
    #[test]
    fn fullscreen_shift_click_on_a_linked_cell_opens_nothing() {
        let (mut app, rx) = interactive_link_app();

        // cb 4 is a left press with Shift held.
        app.process_raw_input_bytes(&sgr_press(4, 31, 6));
        app.process_raw_input_bytes(b"\x1b[<4;31;6m");

        nothing_opened(&rx);
        std::thread::sleep(std::time::Duration::from_millis(300));
        let rendered = forwarded_echo(&app);
        assert!(
            !rendered.contains("[<"),
            "a Shift press selects locally; got {rendered:?}"
        );
    }

    /// A prompt that opens MID-DRAG must not swallow the release: the
    /// clamped release is delivered to the child first, then the prompt
    /// handles the event as usual.
    #[test]
    fn a_prompt_opened_mid_drag_still_delivers_the_release() {
        let mut app = test_app(default_bindings());
        install_mouse_forward_child(&mut app, "\\033[?1000h");

        app.handle_mouse(mouse(MouseEventKind::Down(MouseButton::Left), 30, 5));
        wait_for_forwarded_echo(&app, "[<0;10;5M");

        // Something opens a modal mid-drag (a worker event, a key path).
        app.prompt = PromptState::Command {
            input: TextInput::new(),
            selected: 0,
        };

        app.handle_mouse(mouse(MouseEventKind::Up(MouseButton::Left), 30, 5));

        assert_eq!(
            app.center_mouse_forward, None,
            "the release must disarm the forward even with a prompt up"
        );
        wait_for_forwarded_echo(&app, "[<0;10;5m");
        assert!(
            matches!(app.prompt, PromptState::Command { .. }),
            "the prompt stays open; only the stuck-button hazard is resolved"
        );
    }

    /// A browser closed and opened again is a different browser: the first
    /// one's answer does not reach it.
    #[test]
    fn a_reopened_browser_does_not_take_the_closed_ones_answer() {
        let mut app = test_app(default_bindings());
        let outside = tempdir().expect("outside tempdir");
        app.prompt = browser_typing(&app, outside.path());
        app.handle_key(KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE))
            .unwrap();

        app.open_project_browser();
        crate::app::test_support::finish_ui_jobs(&mut app);

        assert!(matches!(app.prompt, PromptState::BrowseProjects { .. }));
        assert!(app.browser_add.checking.is_none());
    }

    /// A host terminal's answer to a device query, arriving on dux's stdin while
    /// a pane is taking input, must be dropped rather than forwarded: the child
    /// never asked the host anything (dux's own emulator answers it), so the
    /// answer would land at the child's prompt as literal garbage. A pasted copy
    /// of the same bytes is user data and must still forward.
    #[test]
    fn a_host_reply_split_across_a_slow_link_is_still_dropped() {
        let mut app = test_app(default_bindings());
        app.input_target = InputTarget::Agent;
        install_cat_pty(&mut app);
        std::thread::sleep(std::time::Duration::from_millis(100));

        app.process_raw_input_bytes(b"\x1b]11;rgb:0000/");
        // The ambiguity timeout passes with nothing more on stdin.
        app.process_raw_input_bytes(&[]);
        app.process_raw_input_bytes(b"0000/0000\x07");

        assert!(
            app.engine.pty_input.is_empty(),
            "neither half of the host's answer may reach the child"
        );
    }
    /// THE HATCH. Ctrl+click on a linked cell gives the click to a
    /// mouse-tracking app and opens nothing, and the child sees a PLAIN press:
    /// the modifier is how the user reached the app, not something the app
    /// asked about.
    #[test]
    fn windowed_ctrl_click_on_a_linked_cell_forwards_a_plain_press_and_opens_nothing() {
        let mut app = test_app(default_bindings());
        install_mouse_forward_child(&mut app, "\\033[?1000h");
        let rx = recording_opener(&mut app);
        install_linked_cell(&mut app, 4, 9, "P", "https://example.com/pr/1");

        app.handle_mouse(MouseEvent {
            kind: MouseEventKind::Down(MouseButton::Left),
            column: 30,
            row: 5,
            modifiers: KeyModifiers::CONTROL,
        });

        let rendered = wait_for_forwarded_echo(&app, "[<0;10;5M");
        assert!(
            !rendered.contains("[<16;"),
            "the hatch must not leak its own modifier bit to the child; got {rendered:?}"
        );
        nothing_opened(&rx);
        assert!(app.pending_link_click.is_none());
    }

    /// With no app tracking the mouse the hatch chord has nothing to hand the
    /// click to, so it keeps its plain meaning and opens, exactly as the web's
    /// `linkActivateAction` refuses the open only while tracking is on.
    #[test]
    fn ctrl_click_still_opens_when_no_child_is_tracking_the_mouse() {
        let mut app = test_app(default_bindings());
        install_mouse_forward_child(&mut app, "");
        let rx = recording_opener(&mut app);
        install_linked_cell(&mut app, 4, 9, "P", "https://example.com/pr/1");

        let ctrl = |kind| MouseEvent {
            kind,
            column: 30,
            row: 5,
            modifiers: KeyModifiers::CONTROL,
        };
        app.handle_mouse(ctrl(MouseEventKind::Down(MouseButton::Left)));
        app.handle_mouse(ctrl(MouseEventKind::Up(MouseButton::Left)));

        assert_eq!(opened_url(&rx), "https://example.com/pr/1");
    }

    /// The hatch on a scrolled-back pane forwards nothing (the scroll
    /// vocabulary owns the pane), and it must not fall back to focusing the
    /// pane either: two of them in a row would then read as a double click and
    /// maximize the surface, which the fullscreen path never did.
    #[test]
    fn a_hatch_click_while_scrolled_back_does_nothing_at_all() {
        let mut app = test_app(default_bindings());
        install_mouse_forward_child(&mut app, "\\033[?1000h");
        let rx = recording_opener(&mut app);
        install_linked_cell(&mut app, 4, 9, "P", "https://example.com/pr/1");
        app.scroll_mode
            .insert(app.engine.sessions[0].slot_tab_id().to_string());
        app.focus = FocusPane::Left;

        let ctrl = MouseEvent {
            kind: MouseEventKind::Down(MouseButton::Left),
            column: 30,
            row: 5,
            modifiers: KeyModifiers::CONTROL,
        };
        app.handle_mouse(ctrl);
        app.handle_mouse(ctrl);

        assert_eq!(app.center_mouse_forward, None);
        assert_eq!(
            app.focus,
            FocusPane::Left,
            "a refused hatch press does not fall back to focusing the pane"
        );
        assert!(
            app.last_mouse_click.is_none(),
            "and it records no click, so a second one cannot pair with it"
        );
        assert_eq!(
            app.fullscreen_overlay,
            FullscreenOverlay::None,
            "a refused hatch press is not half of a double click"
        );
        nothing_opened(&rx);
        std::thread::sleep(std::time::Duration::from_millis(200));
        let rendered = forwarded_echo(&app);
        assert!(
            !rendered.contains("[<"),
            "and nothing reaches the child either; got {rendered:?}"
        );
    }

    /// Shift is the selection modifier here and the host terminal's own link
    /// modifier while dux holds the mouse, so dux neither opens nor forwards.
    #[test]
    fn windowed_shift_click_on_a_linked_cell_opens_nothing_and_forwards_nothing() {
        let mut app = test_app(default_bindings());
        install_mouse_forward_child(&mut app, "\\033[?1000h");
        let rx = recording_opener(&mut app);
        install_linked_cell(&mut app, 4, 9, "P", "https://example.com/pr/1");

        let shift = |kind| MouseEvent {
            kind,
            column: 30,
            row: 5,
            modifiers: KeyModifiers::SHIFT,
        };
        app.handle_mouse(shift(MouseEventKind::Down(MouseButton::Left)));
        app.handle_mouse(shift(MouseEventKind::Up(MouseButton::Left)));

        nothing_opened(&rx);
        assert_eq!(app.center_mouse_forward, None);
        let rendered = forwarded_echo(&app);
        assert!(
            !rendered.contains("[<"),
            "a Shift press stays dux's selection story; got {rendered:?}"
        );
    }

    /// Opening a link is not a selection gesture: a highlight the user already
    /// completed is left exactly as it was.
    #[test]
    fn opening_a_link_leaves_a_completed_selection_alone() {
        let mut app = test_app(default_bindings());
        install_mouse_forward_child(&mut app, "\\033[?1000h");
        let rx = recording_opener(&mut app);
        install_linked_cell(&mut app, 4, 9, "P", "https://example.com/pr/1");
        app.terminal_selection = Some(TerminalSelection {
            anchor: TermGridPos { row: 0, col: 0 },
            end: TermGridPos { row: 0, col: 4 },
            dragging: false,
            origin: app.snapshot_selection_origin(),
            part: crate::app::CenterPart::Main,
        });

        app.handle_mouse(mouse(MouseEventKind::Down(MouseButton::Left), 30, 5));
        app.handle_mouse(mouse(MouseEventKind::Up(MouseButton::Left), 30, 5));
        assert_eq!(opened_url(&rx), "https://example.com/pr/1");

        assert!(
            app.terminal_selection.is_some(),
            "opening a link must not clear what the user had selected"
        );
    }
}
