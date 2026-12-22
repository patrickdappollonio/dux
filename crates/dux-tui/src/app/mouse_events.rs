//! Mouse dispatch: click registration, pointer targets, wheel routing, and
//! the mouse reports a centre pane forwards to its child.

use super::mouse_targets::contains_point;
use super::{
    App, CenterMode, FocusPane, FullscreenOverlay, MouseClickTarget, PromptState, RecentMouseClick,
    RightSection,
};
use super::{MouseTarget, PaneLayout};
use crossterm::event::{MouseButton, MouseEvent, MouseEventKind};
use dux_core::pty::ScrollDirection;
use std::time::{Duration, Instant};

/// Lines moved per mouse-wheel tick for local scrolling, and wheel reports a
/// forwarded tick sends, so a program that moves a line per report keeps pace.
/// Matches `WHEEL_SCROLL_SENSITIVITY` in the web's `components/terminal/constants.ts`.
pub(super) const MOUSE_WHEEL_LINES: usize = 3;

pub(super) fn wheel_lines<T: TryFrom<usize>>() -> T {
    T::try_from(MOUSE_WHEEL_LINES)
        .ok()
        .expect("three lines fit in every integer type")
}

pub(super) const DOUBLE_CLICK_THRESHOLD: Duration = Duration::from_millis(500);

impl App {
    pub(super) fn register_mouse_click(
        &mut self,
        target: MouseClickTarget,
        item_index: Option<usize>,
    ) -> bool {
        let now = Instant::now();
        if let Some(last) = self.last_mouse_click
            && last.target == target
            && last.item_index == item_index
            && now.duration_since(last.at) <= DOUBLE_CLICK_THRESHOLD
        {
            self.last_mouse_click = None;
            return true;
        }

        self.last_mouse_click = Some(RecentMouseClick {
            target,
            item_index,
            at: now,
        });
        false
    }

    fn route_prompt_mouse(&mut self, mouse: MouseEvent) -> Option<bool> {
        if !matches!(self.prompt, PromptState::None)
            && self.center_mouse_forward.is_some()
            && matches!(mouse.kind, MouseEventKind::Up(_))
        {
            self.finish_center_mouse_forward(mouse);
        }
        if !matches!(self.prompt, PromptState::None) {
            return Some(self.handle_prompt_mouse(mouse));
        }
        None
    }

    fn dismiss_noninteractive_fullscreen_mouse(&mut self, mouse: MouseEvent) -> bool {
        if !matches!(self.fullscreen_overlay, FullscreenOverlay::None)
            && matches!(mouse.kind, MouseEventKind::Down(MouseButton::Left))
            && !self
                .mouse_layout
                .focused_term
                .is_some_and(|rect| contains_point(rect, mouse.column, mouse.row))
        {
            self.close_top_overlay();
            return true;
        }
        false
    }

    fn intercept_mouse_before_targets(&mut self, mouse: MouseEvent) -> bool {
        if matches!(self.center_mode, CenterMode::Agent)
            && !matches!(self.fullscreen_overlay, FullscreenOverlay::StartupLog)
            && (self.handle_takeover_card_mouse(mouse) || self.handle_dormant_card_mouse(mouse))
        {
            return true;
        }
        if self.handle_pending_link_mouse(mouse) {
            return true;
        }
        self.handle_pending_pr_banner_mouse(mouse)
    }

    fn handle_pointer_target(&mut self, target: MouseTarget, mouse: MouseEvent) {
        if self.handle_left_pointer_target(target) {
            return;
        }
        if target == MouseTarget::Center {
            let double_click = self.register_mouse_click(MouseClickTarget::CenterPane, None);
            self.focus = FocusPane::Center;
            if double_click {
                self.activate_center_agent_from_mouse();
            } else {
                self.begin_windowed_terminal_selection(mouse);
            }
            return;
        }
        self.handle_files_pointer_target(target, mouse);
    }

    fn handle_primary_mouse_down(&mut self, mouse: MouseEvent, layout: PaneLayout) {
        // A new press retires any previous row drag, wherever it lands, since a
        // release does not always come back and a stale gesture would finish later.
        self.row_drag = None;
        self.tab_drag = None;
        self.end_terminal_selection_drag();
        // The layout control can sit on the divider's own row, and a press on
        // one of its words is the control's rather than a drag.
        if layout == PaneLayout::Windowed && self.handle_dock_chrome_press(mouse.column, mouse.row)
        {
            return;
        }
        if layout == PaneLayout::Windowed
            && let Some(drag) = self.resize_drag_at_mouse(mouse.column, mouse.row)
        {
            self.mouse_drag = Some(drag);
            self.dock_drag_began_pct = self.terminal_dock_pct;
            self.update_dragged_panes(mouse.column, mouse.row);
            return;
        }
        if layout == PaneLayout::Windowed
            && self.handle_agent_tab_strip_click(mouse.column, mouse.row)
        {
            return;
        }
        if layout == PaneLayout::Windowed {
            self.focus_part_under(mouse.column, mouse.row);
        }
        if self.handle_pr_banner_press(mouse, layout) {
            return;
        }
        if self.handle_center_link_press(mouse) {
            return;
        }
        if self.begin_center_mouse_forward(mouse) {
            return;
        }
        if let Some(target) = self.mouse_target(mouse.column, mouse.row) {
            self.handle_pointer_target(target, mouse);
        }
    }

    fn route_mouse_wheel(&mut self, mouse: MouseEvent, direction: ScrollDirection) {
        match self.mouse_target(mouse.column, mouse.row) {
            Some(MouseTarget::LeftRow(_) | MouseTarget::LeftPane) => {
                self.scroll_left_list(direction);
            }
            Some(MouseTarget::Center)
                if self.scroll_part_under(mouse.column, mouse.row, direction) => {}
            Some(MouseTarget::Center) => self.handle_center_mouse_wheel(mouse),
            Some(MouseTarget::UnstagedFile(_)) => {
                self.scroll_file_selection(RightSection::Unstaged, direction);
            }
            Some(MouseTarget::StagedFile(_)) => {
                self.scroll_file_selection(RightSection::Staged, direction);
            }
            Some(MouseTarget::CommitChrome | MouseTarget::CommitText) => {
                self.focus = FocusPane::Files;
                self.right_section = RightSection::CommitInput;
                self.scroll_commit_input(direction);
            }
            _ => {}
        }
    }

    fn dispatch_mouse_event(&mut self, mouse: MouseEvent, layout: PaneLayout) {
        match mouse.kind {
            MouseEventKind::Down(MouseButton::Left) => {
                self.handle_primary_mouse_down(mouse, layout);
            }
            MouseEventKind::Down(MouseButton::Middle | MouseButton::Right) => {
                self.begin_center_mouse_forward(mouse);
            }
            MouseEventKind::Drag(_) if self.center_mouse_forward.is_some() => {
                self.continue_center_mouse_forward(mouse);
            }
            MouseEventKind::Up(_) if self.center_mouse_forward.is_some() => {
                self.finish_center_mouse_forward(mouse);
            }
            MouseEventKind::Drag(MouseButton::Left) if self.mouse_drag.is_some() => {
                self.update_dragged_panes(mouse.column, mouse.row);
            }
            MouseEventKind::Up(MouseButton::Left) if self.mouse_drag.take().is_some() => {
                self.persist_pane_widths();
            }
            // A selection drag on the minimized grid. The press that started it
            // cleared the row drag, so the two can never be live at once.
            MouseEventKind::Drag(MouseButton::Left) | MouseEventKind::Up(MouseButton::Left)
                if layout == PaneLayout::Windowed && self.terminal_selection_is_dragging() =>
            {
                self.handle_terminal_selection_mouse(mouse);
            }
            // The divider drag returns before the sidebar hit-test, so a pane resize
            // and a row reorder can never be live at once; these arms sit after it.
            MouseEventKind::Drag(MouseButton::Left) if self.tab_drag.is_some() => {
                self.continue_tab_drag(mouse);
            }
            MouseEventKind::Up(MouseButton::Left) if self.tab_drag.is_some() => {
                self.finish_tab_drag();
            }
            MouseEventKind::Drag(MouseButton::Left) if self.row_drag.is_some() => {
                self.continue_row_drag(mouse);
            }
            MouseEventKind::Up(MouseButton::Left) if self.row_drag.is_some() => {
                self.finish_row_drag();
            }
            MouseEventKind::ScrollDown => self.route_mouse_wheel(mouse, ScrollDirection::Down),
            MouseEventKind::ScrollUp => self.route_mouse_wheel(mouse, ScrollDirection::Up),
            _ => {}
        }
    }

    pub(crate) fn handle_mouse(&mut self, mouse: MouseEvent) -> bool {
        let _quiet = dux_core::folder_wait::ask_nothing();
        self.in_input_pass(false, |app| app.route_mouse(mouse))
    }

    fn route_mouse(&mut self, mouse: MouseEvent) -> bool {
        if self.server_log_viewer.is_some() {
            self.handle_server_log_mouse(mouse);
            return false;
        }
        if let Some(should_exit) = self.route_prompt_mouse(mouse) {
            return should_exit;
        }
        self.pressed_button = None;

        if self.route_help_mouse(mouse) {
            return false;
        }
        if self.route_startup_log_mouse(mouse) {
            return false;
        }
        if self.dismiss_noninteractive_fullscreen_mouse(mouse) {
            return false;
        }

        let windowed = if matches!(self.fullscreen_overlay, FullscreenOverlay::None) {
            PaneLayout::Windowed
        } else {
            PaneLayout::Maximized
        };
        if self.intercept_mouse_before_targets(mouse) {
            return false;
        }
        self.dispatch_mouse_event(mouse, windowed);
        false
    }
}

#[cfg(test)]
mod tests {
    use crate::app::mouse_events::DOUBLE_CLICK_THRESHOLD;
    use crate::app::test_support::*;
    use crate::app::{
        CenterMode, DraggedDivider, FocusPane, FullscreenOverlay, InputTarget, MouseClickTarget,
    };
    use crate::model::SessionSurface;
    use crate::pty::PtyClient;
    use crossterm::event::{MouseButton, MouseEventKind};
    use dux_core::ids::TabId;
    use ratatui::layout::Rect;

    #[test]
    fn a_press_that_releases_where_it_landed_stays_a_plain_click() {
        let mut app = drag_test_app();
        let x = app.mouse_layout.left_list.x;
        let y = left_row_y(&app, 1);

        app.handle_mouse(mouse(MouseEventKind::Down(MouseButton::Left), x, y));
        assert!(app.row_drag.is_some(), "the press arms a gesture");
        assert_eq!(app.selected_left, 1, "the press still selects the row");
        app.handle_mouse(mouse(MouseEventKind::Up(MouseButton::Left), x, y));

        assert!(app.row_drag.is_none(), "the release retires the gesture");
        let order: Vec<&str> = app.engine.sessions.iter().map(|s| s.id.as_str()).collect();
        assert_eq!(
            order,
            vec!["s1", "s2", "s3", "s4"],
            "a click reorders nothing"
        );
    }

    #[test]
    fn a_move_inside_the_source_row_leaves_the_gesture_a_click() {
        let mut app = drag_test_app();
        let x = app.mouse_layout.left_list.x;
        let y = left_row_y(&app, 1);

        app.handle_mouse(mouse(MouseEventKind::Down(MouseButton::Left), x, y));
        app.handle_mouse(mouse(MouseEventKind::Drag(MouseButton::Left), x + 4, y));

        let drag = app.row_drag.as_ref().expect("gesture still armed");
        assert!(!drag.promoted, "a move within the row is not a drag");
        assert_eq!(drag.hover, None, "an unpromoted gesture has no drop target");
    }

    #[test]
    fn a_move_onto_another_row_promotes_the_gesture_and_tracks_the_hover() {
        let mut app = drag_test_app();
        let x = app.mouse_layout.left_list.x;

        app.handle_mouse(mouse(
            MouseEventKind::Down(MouseButton::Left),
            x,
            left_row_y(&app, 0),
        ));
        app.handle_mouse(mouse(
            MouseEventKind::Drag(MouseButton::Left),
            x,
            left_row_y(&app, 2),
        ));

        let drag = app.row_drag.as_ref().expect("gesture still live");
        assert!(drag.promoted, "reaching another row promotes the gesture");
        assert_eq!(drag.source, 0);
        assert_eq!(drag.hover, Some(2));
        assert!(
            app.last_mouse_click.is_none(),
            "a promoted press can no longer pair into a double click",
        );
    }

    /// The same guard, cleared by the other retirements: a trip to another
    /// window and back is not a double click, so the same link clicked again on
    /// the user's return opens again.
    #[test]
    fn a_focus_trip_makes_the_same_cell_a_first_click_again() {
        let mut app = test_app(default_bindings());
        install_mouse_forward_child(&mut app, "\\033[?1000h");
        let rx = recording_opener(&mut app);
        install_linked_cell(&mut app, 4, 9, "P", "https://example.com/pr/1");

        app.handle_mouse(mouse(MouseEventKind::Down(MouseButton::Left), 30, 5));
        app.handle_mouse(mouse(MouseEventKind::Up(MouseButton::Left), 30, 5));
        assert_eq!(opened_url(&rx), "https://example.com/pr/1");

        app.handle_terminal_event(ratatui::crossterm::event::Event::FocusLost);
        assert!(app.last_link_open.is_none());
        app.handle_terminal_event(ratatui::crossterm::event::Event::FocusGained);

        app.handle_mouse(mouse(MouseEventKind::Down(MouseButton::Left), 30, 5));
        app.handle_mouse(mouse(MouseEventKind::Up(MouseButton::Left), 30, 5));

        assert_eq!(
            opened_url(&rx),
            "https://example.com/pr/1",
            "clicking the link again after leaving the window is a first click"
        );
    }

    /// The repeat-open guard is a screen cell, so it only means "the same link
    /// twice" while the same picture is on screen. Switching surface retires it
    /// with everything else stamped against that picture: the same coordinates
    /// on the next agent are a different link, and a first click on it opens.
    #[test]
    fn the_same_cell_on_another_surface_is_a_first_click_again() {
        let mut app = test_app(default_bindings());
        install_mouse_forward_child(&mut app, "\\033[?1000h");
        let rx = recording_opener(&mut app);
        install_linked_cell(&mut app, 4, 9, "P", "https://example.com/first");

        app.handle_mouse(mouse(MouseEventKind::Down(MouseButton::Left), 30, 5));
        app.handle_mouse(mouse(MouseEventKind::Up(MouseButton::Left), 30, 5));
        assert_eq!(opened_url(&rx), "https://example.com/first");
        assert!(
            app.last_link_open.is_some(),
            "test setup: the guard is armed on that cell"
        );

        // Another surface, with a link of its own under the very same point,
        // clicked well inside the double-click window.
        let terminal_id = "terminal-1".to_string();
        app.engine.companion_terminals.insert(
            terminal_id.clone(),
            dux_core::model::CompanionTerminal {
                owner: dux_core::model::TerminalOwner::Standalone,
                label: "shell".to_string(),
                foreground_cmd: None,
                client: PtyClient::spawn(
                    "sh",
                    &["-c".to_string(), "sleep 5".to_string()],
                    std::path::Path::new("."),
                    16,
                    55,
                    100,
                )
                .expect("spawn pty"),
                sort_order: 0,
                created_at: chrono::Utc::now(),
            },
        );
        app.session_surface = SessionSurface::Terminal;
        app.active_terminal_id = Some(terminal_id);
        app.refresh_snapshot_buf();
        assert!(
            app.last_link_open.is_none(),
            "the guard belongs to the picture that just left the screen"
        );
        install_linked_cell(&mut app, 4, 9, "P", "https://example.com/second");

        app.handle_mouse(mouse(MouseEventKind::Down(MouseButton::Left), 30, 5));
        app.handle_mouse(mouse(MouseEventKind::Up(MouseButton::Left), 30, 5));

        assert_eq!(
            opened_url(&rx),
            "https://example.com/second",
            "a first click on another agent's link must not be refused as a repeat"
        );
    }

    /// Switching a part to another pty retires the record where the SELECTION
    /// is retired, eagerly: coming back to the original tab must not resurrect
    /// a press that belongs to a view the user has since left and returned to.
    #[test]
    fn switching_tab_away_and_back_retires_a_pending_press() {
        let mut app = test_app(default_bindings());
        install_mouse_forward_child(&mut app, "\\033[?1000h");
        let rx = recording_opener(&mut app);
        install_linked_cell(&mut app, 4, 9, "P", "https://example.com/pr/1");
        let session_id = app.engine.sessions[0].id.clone();

        app.handle_mouse(mouse(MouseEventKind::Down(MouseButton::Left), 30, 5));
        assert!(app.pending_link_click.is_some());

        // Away to another tab of the same agent, with a child of its own, and
        // back: the part's own switch of pty.
        let slot_tab = app.engine.sessions[0].slot_tab_id().as_str().to_string();
        seed_input_tab(&mut app, &session_id, "tab-x", "codex", 1);
        app.engine.providers.insert(
            TabId::new("tab-x"),
            PtyClient::spawn(
                "sh",
                &["-c".to_string(), "sleep 5".to_string()],
                std::path::Path::new("."),
                16,
                55,
                100,
            )
            .expect("spawn pty"),
        );
        app.set_focused_tab(&session_id, "tab-x");
        app.refresh_snapshot_buf();
        app.set_focused_tab(&session_id, &slot_tab);
        app.refresh_snapshot_buf();

        assert_eq!(
            app.selected_terminal_surface_id().as_deref(),
            Some(app.engine.sessions[0].slot_tab_id().as_str()),
            "test setup: the original surface is back on screen"
        );
        assert!(
            app.pending_link_click.is_none(),
            "the record went with the surface it was stamped against"
        );
        app.handle_mouse(mouse(MouseEventKind::Up(MouseButton::Left), 30, 5));
        nothing_opened(&rx);
    }

    /// A consumed banner press is not half of a double click. Without dropping
    /// the record, a click in the pane, a click on the banner and a click back
    /// in the pane would read as a pair and maximize the surface.
    #[test]
    fn a_banner_press_cannot_become_half_of_a_double_click() {
        let mut app = test_app(default_bindings());
        install_mouse_layout(&mut app);
        let rx = recording_opener(&mut app);
        install_pr_banner(&mut app);

        app.handle_mouse(mouse(MouseEventKind::Down(MouseButton::Left), 30, 5));
        click_band(&mut app, 30, 19);
        app.handle_mouse(mouse(MouseEventKind::Down(MouseButton::Left), 30, 5));

        assert!(
            matches!(app.fullscreen_overlay, FullscreenOverlay::None),
            "two pane clicks either side of a banner click are not a double click"
        );
        assert_eq!(opened_url(&rx), "https://github.com/owner/repo/pull/42");
        nothing_opened(&rx);
    }

    #[test]
    fn mouse_up_between_clicks_does_not_break_double_click() {
        let mut app = test_app(default_bindings());
        install_mouse_layout(&mut app);
        app.selected_left = 1;
        app.center_mode = CenterMode::Agent;
        app.focus = FocusPane::Center;
        app.engine.providers.insert(
            TabId::new("session-1-slot"),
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

        // Down → Up → Down mirrors what the event loop sees for a real
        // double-click.  The Up must not interfere with detection.
        app.handle_mouse(mouse(MouseEventKind::Down(MouseButton::Left), 30, 5));
        app.handle_mouse(mouse(MouseEventKind::Up(MouseButton::Left), 30, 5));
        app.handle_mouse(mouse(MouseEventKind::Down(MouseButton::Left), 30, 5));

        assert_eq!(app.input_target, InputTarget::Agent);
        assert_eq!(app.fullscreen_overlay, FullscreenOverlay::Agent);
    }

    #[test]
    fn double_click_same_pane_same_item() {
        let bindings = default_bindings();
        let mut app = test_app(bindings);

        let first = app.register_mouse_click(MouseClickTarget::LeftPane, Some(2));
        assert!(!first, "first click must not be a double-click");

        let second = app.register_mouse_click(MouseClickTarget::LeftPane, Some(2));
        assert!(
            second,
            "second click on the same item within threshold must be a double-click"
        );
    }

    #[test]
    fn no_double_click_same_pane_different_item() {
        let bindings = default_bindings();
        let mut app = test_app(bindings);

        let first = app.register_mouse_click(MouseClickTarget::LeftPane, Some(2));
        assert!(!first);

        let second = app.register_mouse_click(MouseClickTarget::LeftPane, Some(5));
        assert!(
            !second,
            "clicking a different item in the same pane must NOT be a double-click"
        );
    }

    #[test]
    fn no_double_click_same_item_after_timeout() {
        let bindings = default_bindings();
        let mut app = test_app(bindings);

        let first = app.register_mouse_click(MouseClickTarget::LeftPane, Some(2));
        assert!(!first);

        // Simulate timeout by back-dating the stored click.
        if let Some(ref mut last) = app.last_mouse_click {
            last.at -= DOUBLE_CLICK_THRESHOLD + std::time::Duration::from_millis(1);
        }

        let second = app.register_mouse_click(MouseClickTarget::LeftPane, Some(2));
        assert!(
            !second,
            "clicking the same item after the threshold must NOT be a double-click"
        );
    }

    #[test]
    fn no_double_click_different_pane_same_index() {
        let bindings = default_bindings();
        let mut app = test_app(bindings);

        let first = app.register_mouse_click(MouseClickTarget::LeftPane, Some(0));
        assert!(!first);

        let second = app.register_mouse_click(MouseClickTarget::UnstagedPane, Some(0));
        assert!(
            !second,
            "clicking the same index in a different pane must NOT be a double-click"
        );
    }

    #[test]
    fn double_click_resets_after_trigger() {
        let bindings = default_bindings();
        let mut app = test_app(bindings);

        app.register_mouse_click(MouseClickTarget::LeftPane, Some(1));
        let triggered = app.register_mouse_click(MouseClickTarget::LeftPane, Some(1));
        assert!(triggered);

        let after = app.register_mouse_click(MouseClickTarget::LeftPane, Some(1));
        assert!(
            !after,
            "after a double-click triggers, the next click must start a new sequence"
        );
    }

    #[test]
    fn double_click_center_pane_no_item_index() {
        let bindings = default_bindings();
        let mut app = test_app(bindings);

        let first = app.register_mouse_click(MouseClickTarget::CenterPane, None);
        assert!(!first);

        let second = app.register_mouse_click(MouseClickTarget::CenterPane, None);
        assert!(
            second,
            "double-click on center pane (no item index) must work"
        );
    }
    #[test]
    fn mouse_journey_can_switch_focus_across_all_panes() {
        let mut app = test_app(default_bindings());
        install_mouse_layout(&mut app);

        app.handle_mouse(mouse(MouseEventKind::Down(MouseButton::Left), 99, 0));
        assert_eq!(app.focus, FocusPane::Files);

        app.handle_mouse(mouse(MouseEventKind::Down(MouseButton::Left), 30, 5));
        assert_eq!(app.focus, FocusPane::Center);

        app.handle_mouse(mouse(MouseEventKind::Down(MouseButton::Left), 0, 0));
        assert_eq!(app.focus, FocusPane::Left);
    }

    /// The divider grip is dux's (the mouse "dux wins" rule): when a divider
    /// column overlaps the terminal rect, the resize drag wins over click
    /// forwarding.
    #[test]
    fn windowed_divider_drag_wins_over_click_forwarding() {
        let mut app = test_app(default_bindings());
        install_mouse_forward_child(&mut app, "\\033[?1000h");
        // Stretch the recorded terminal rect over the left divider column
        // (center.x == 20 in the synthetic layout) so the two claims overlap.
        app.mouse_layout.focused_term = Some(Rect::new(20, 1, 56, 16));

        app.handle_mouse(mouse(MouseEventKind::Down(MouseButton::Left), 20, 5));

        assert_eq!(
            app.mouse_drag,
            Some(DraggedDivider::Left),
            "the divider grab must win"
        );
        assert_eq!(app.center_mouse_forward, None);
        std::thread::sleep(std::time::Duration::from_millis(300));
        let rendered = forwarded_echo(&app);
        assert!(
            !rendered.contains("[<"),
            "a divider grab must not also forward a click; got {rendered:?}"
        );
        // Clean up the drag so the Up arm does not persist pane widths.
        app.handle_mouse(mouse(MouseEventKind::Up(MouseButton::Left), 20, 5));
    }

    /// The click-outside dismiss must keep working: it is the only way out of
    /// the maximized surface with the mouse.
    #[test]
    fn click_outside_maximized_agent_still_minimizes() {
        let mut app = test_app(default_bindings());
        app.fullscreen_overlay = FullscreenOverlay::Agent;
        let mut terminal = test_terminal();
        draw_frame(&mut app, &mut terminal);

        let term = app
            .mouse_layout
            .focused_term
            .expect("the maximized surface records its terminal area");
        assert!(
            term.x > 0,
            "the maximized surface must leave a margin to click in"
        );

        app.handle_mouse(mouse(MouseEventKind::Down(MouseButton::Left), 0, term.y));

        assert_eq!(
            app.fullscreen_overlay,
            FullscreenOverlay::None,
            "a click outside the maximized agent still minimizes it"
        );
    }
}
