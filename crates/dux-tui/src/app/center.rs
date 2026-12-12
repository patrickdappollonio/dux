//! The agent pane and its terminal: tab and agent actions, scroll actions,
//! typing and forwarding into the PTY.

use super::changes_tree::diff_max_scroll;
use super::components::FocusStep;
use super::mouse_events::{DOUBLE_CLICK_THRESHOLD, MOUSE_WHEEL_LINES, wheel_lines};
use super::mouse_targets::{contains_point, relative_point};
use super::row_card::changes_agent_row;
use super::selection::snapshot_cell_columns;
use super::terminal_links::{LinkPressDecision, sgr_button_code};
use super::{
    App, CenterMode, FocusPane, FullscreenOverlay, InputTarget, KeyClaim, LaunchView,
    MouseReporting, OnDormant, PendingLinkClick,
};
use crate::keybindings::{Action, BindingScope};
use crate::model::SessionSurface;
use anyhow::Result;
use crossterm::event::{KeyCode, KeyEvent, MouseButton, MouseEvent, MouseEventKind};
use dux_core::ids::{SessionIdRef, TabIdRef};
use dux_core::pty::ScrollDirection;
use std::time::Instant;

/// Forward a wheel event to the child instead of scrolling dux: `None` follows
/// mouse reporting, `Some` overrides. Page keys have their own rule below.
pub(super) fn should_forward_wheel(forward_scroll: Option<bool>, mouse: MouseReporting) -> bool {
    match forward_scroll {
        Some(v) => v,
        None => mouse == MouseReporting::On,
    }
}

/// Forward a page key to the child: in the alt screen there is no host
/// scrollback to page, so page keys need no mouse mode.
pub(super) fn should_forward_page(
    forward_scroll: Option<bool>,
    screen: dux_core::pty::ScreenBuffer,
) -> bool {
    match forward_scroll {
        Some(v) => v,
        None => screen == dux_core::pty::ScreenBuffer::Alternate,
    }
}

impl App {
    pub(super) fn route_minimized_center_key(&mut self, key: KeyEvent) -> bool {
        let typing_owns_key = crate::keybindings::center_typing_owns_key(
            &key,
            if self.engine.config.ui.tab_reaches_agent {
                crate::keybindings::TabKey::ReachesAgent
            } else {
                crate::keybindings::TabKey::MovesPanes
            },
            self.extended_keys,
        );
        let card_owns_center = self.takeover_card_owns_center_key();
        let claim = if typing_owns_key {
            KeyClaim::Typing
        } else {
            KeyClaim::Dux
        };
        if card_owns_center && self.handle_takeover_card_key(key, claim) {
            return true;
        }
        if !typing_owns_key {
            return false;
        }
        if self.keys_type_into_program() {
            self.forward_typing_key_to_center(&key);
            return true;
        }
        // Scrolled back, Tab reaching the agent is swallowed rather than
        // moving panes.
        !card_owns_center
            && self.center_typeable()
            && self.engine.config.ui.tab_reaches_agent
            && matches!(key.code, KeyCode::Tab | KeyCode::BackTab)
    }

    fn focus_or_activate_center(&mut self, key: KeyEvent) -> Result<()> {
        if self.center_typeable() {
            if !self.scroll_mode_active() {
                self.forward_typing_key_to_center(&key);
            }
        } else {
            self.activate_center_agent(OnDormant::Launch, LaunchView::Minimized)?;
        }
        Ok(())
    }

    fn toggle_center_fullscreen(&mut self) -> Result<()> {
        if matches!(self.fullscreen_overlay, FullscreenOverlay::None) {
            self.activate_center_agent(OnDormant::Launch, LaunchView::Fullscreen)?;
        } else {
            self.close_top_overlay();
        }
        Ok(())
    }

    fn open_center_macro_bar(&mut self) {
        if self.scroll_mode_active() {
            return;
        }
        if self.selected_terminal_surface_client().is_none() {
            let focus_key = self.bindings.label_for(Action::FocusAgent);
            self.set_error(format!(
                "No running agent or terminal in this pane to send macros to. Press {focus_key} to launch the focused tab first."
            ));
            return;
        }
        self.open_macro_bar();
    }

    fn handle_center_tab_action(&mut self, action: Action) -> Result<bool> {
        // A terminal row's tabs are a dock strip of their own.
        if self.dock_has_focus() || self.selected_row_first_tab().is_some() {
            return Ok(self.handle_dock_tab_action(action));
        }
        match action {
            Action::NextTab => self.focus_tab_relative(FocusStep::Forward),
            Action::PrevTab => self.focus_tab_relative(FocusStep::Backward),
            Action::NewTab => self.open_new_tab_provider_prompt()?,
            Action::CloseTab => self.close_focused_tab_prompt(),
            Action::StopTab => self.stop_focused_tab_prompt(),
            Action::MakeTabFirst => self.make_focused_tab_first(),
            Action::MoveTabLeft => self.move_focused_tab(super::reorder::MoveDir::Up),
            Action::MoveTabRight => self.move_focused_tab(super::reorder::MoveDir::Down),
            Action::SelectTab1 => self.focus_tab_index(0),
            Action::SelectTab2 => self.focus_tab_index(1),
            Action::SelectTab3 => self.focus_tab_index(2),
            Action::SelectTab4 => self.focus_tab_index(3),
            Action::SelectTab5 => self.focus_tab_index(4),
            Action::SelectTab6 => self.focus_tab_index(5),
            Action::SelectTab7 => self.focus_tab_index(6),
            Action::SelectTab8 => self.focus_tab_index(7),
            Action::SelectTab9 => self.focus_tab_index(8),
            _ => return Ok(false),
        }
        Ok(true)
    }

    fn handle_center_agent_action(&mut self, action: Action, key: KeyEvent) -> Result<()> {
        if changes_agent_row(action) && self.refuse_row_change() {
            return Ok(());
        }
        if self.handle_center_tab_action(action)? {
            return Ok(());
        }
        match action {
            Action::FocusAgent => self.focus_or_activate_center(key)?,
            Action::ToggleFullscreen => self.toggle_center_fullscreen()?,
            Action::OpenMacroBar => self.open_center_macro_bar(),
            Action::ShowTerminal => self.show_or_open_first_terminal(),
            Action::CycleTerminalLayout => self.cycle_terminal_layout(),
            Action::DeleteSession if self.focused_terminal_to_close().is_some() => {
                self.confirm_close_focused_terminal();
            }
            Action::DeleteSession => self.confirm_delete_selected_session(),
            Action::RenameSession => self.open_rename_session(),
            Action::OpenAgentInfo => self.open_agent_info(),
            Action::OpenCurrentPullRequest if self.current_pr_info().is_some() => {
                self.open_current_pr_in_browser();
            }
            Action::NextPullRequest if self.center_takes_typing() => {
                self.forward_typing_key_to_center(&key);
            }
            Action::NextPullRequest => self.step_pull_request(),
            // A stopped agent beside its terminals starts its first tab,
            // whichever part has focus.
            Action::ReconnectAgent if self.selected_agent_stopped_beside_dock() => {
                self.start_stopped_agent();
            }
            Action::ReconnectAgent => {
                self.activate_center_agent(OnDormant::Launch, LaunchView::Minimized)?;
            }
            _ => {}
        }
        Ok(())
    }

    fn scroll_center_page_up(&mut self, key: &KeyEvent) {
        if let CenterMode::Diff { ref mut scroll, .. } = self.center_mode {
            let page = usize::from(self.last_diff_height.max(1));
            *scroll = scroll.saturating_sub(page);
        } else if self.center_typeable() && self.should_forward_center_page() {
            self.forward_typing_key_to_center(key);
        } else if self.focused_pty_size().0 > 0 {
            self.scroll_pty(ScrollDirection::Up, usize::from(self.focused_pty_size().0));
        }
    }

    fn scroll_center_page_down(&mut self, key: &KeyEvent) {
        if let CenterMode::Diff { ref mut scroll, .. } = self.center_mode {
            let page = usize::from(self.last_diff_height.max(1));
            let max_scroll = diff_max_scroll(self.last_diff_visual_lines, self.last_diff_height);
            *scroll = scroll.saturating_add(page).min(max_scroll);
        } else if self.center_typeable() && self.should_forward_center_page() {
            self.forward_typing_key_to_center(key);
        } else if self.focused_pty_size().0 > 0 {
            self.scroll_pty(
                ScrollDirection::Down,
                usize::from(self.focused_pty_size().0),
            );
        }
    }

    fn scroll_center_line_up(&mut self, key: &KeyEvent) {
        if let CenterMode::Diff { ref mut scroll, .. } = self.center_mode {
            *scroll = scroll.saturating_sub(1);
        } else if !self.center_scroll_keys_gated() {
            if self.focused_pty_size().0 > 0 {
                self.scroll_pty(ScrollDirection::Up, 1);
            }
        } else {
            self.forward_typing_key_to_center(key);
        }
    }

    fn scroll_center_line_down(&mut self, key: &KeyEvent) {
        if let CenterMode::Diff { ref mut scroll, .. } = self.center_mode {
            let max_scroll = diff_max_scroll(self.last_diff_visual_lines, self.last_diff_height);
            *scroll = scroll.saturating_add(1).min(max_scroll);
        } else if !self.center_scroll_keys_gated() {
            if self.focused_pty_size().0 > 0 {
                self.scroll_pty(ScrollDirection::Down, 1);
            }
        } else {
            self.forward_typing_key_to_center(key);
        }
    }

    fn scroll_center_to_bottom(&mut self, key: &KeyEvent) {
        if let CenterMode::Diff { ref mut scroll, .. } = self.center_mode {
            *scroll = diff_max_scroll(self.last_diff_visual_lines, self.last_diff_height);
        } else if !self.center_scroll_keys_gated() {
            self.reset_pty_scrollback();
        } else {
            self.forward_typing_key_to_center(key);
        }
    }

    fn scroll_center_to_top(&mut self, key: &KeyEvent) {
        if let CenterMode::Diff { ref mut scroll, .. } = self.center_mode {
            *scroll = 0;
        } else if !self.center_scroll_keys_gated() {
            self.set_pty_scrollback_max();
        } else {
            self.forward_typing_key_to_center(key);
        }
    }

    fn handle_center_scroll_action(&mut self, action: Action, key: &KeyEvent) -> bool {
        match action {
            Action::ScrollPageUp => self.scroll_center_page_up(key),
            Action::ScrollPageDown => self.scroll_center_page_down(key),
            Action::ScrollLineUp => self.scroll_center_line_up(key),
            Action::ScrollLineDown => self.scroll_center_line_down(key),
            Action::ScrollToBottom => self.scroll_center_to_bottom(key),
            Action::ScrollToTop => self.scroll_center_to_top(key),
            _ => return false,
        }
        true
    }

    /// True while keys typed at the center pane go to its child: a live,
    /// typeable surface at the live edge with no take-over card over it.
    pub(crate) fn center_takes_typing(&self) -> bool {
        self.center_typeable() && !self.scroll_mode_active() && !self.card_covers_center()
    }

    fn forward_unbound_center_key(&mut self, key: &KeyEvent) {
        if self.center_typeable() && !self.scroll_mode_active() {
            self.forward_typing_key_to_center(key);
        }
    }

    pub(super) fn handle_center_key(&mut self, key: KeyEvent) -> Result<()> {
        let in_diff = matches!(self.center_mode, CenterMode::Diff { .. });
        let Some(action) = self.bindings.lookup(&key, BindingScope::Center) else {
            if !in_diff {
                self.forward_unbound_center_key(&key);
            }
            return Ok(());
        };

        if self.handle_center_scroll_action(action, &key) {
            return Ok(());
        }
        if !in_diff {
            self.handle_center_agent_action(action, key)?;
        }
        Ok(())
    }

    /// True when a typeable center pane is at the live edge, where scroll keys
    /// must reach the PTY. Other center-pane states consume scroll bindings.
    fn center_scroll_keys_gated(&self) -> bool {
        self.center_typeable()
            && !self.scroll_mode_active()
            && self
                .selected_terminal_surface_client()
                .is_none_or(|p| p.scrollback_offset() == 0)
    }

    /// Page-key forwarding for the minimized typeable pane: according to
    /// `forward_scroll`, or the live alt-screen state when it is auto.
    fn should_forward_center_page(&self) -> bool {
        let fs = self.selected_surface_forward_scroll();
        let alt = if self
            .selected_terminal_surface_client()
            .is_some_and(dux_core::pty::PtyClient::is_alt_screen)
        {
            dux_core::pty::ScreenBuffer::Alternate
        } else {
            dux_core::pty::ScreenBuffer::Primary
        };
        should_forward_page(fs, alt)
    }

    /// Encode a typed key for the focused center PTY, write it, and stamp the typing
    /// window so its echo is not read as work. The stamp resolves under the surface
    /// id here because `input_target` is `None` in this mode.
    pub(super) fn forward_typing_key_to_center(&mut self, key: &KeyEvent) {
        let Some(provider) = self.selected_terminal_surface_client() else {
            return;
        };
        // The child's DECCKM state is read at encode time so an app that
        // flips it mid-session gets the form it currently expects.
        let cursor_keys = crate::key_encode::CursorKeys::of(provider);
        let bytes = if self.extended_keys == crate::keybindings::ExtendedKeys::On {
            crate::key_encode::encode_for_child(key, cursor_keys)
        } else {
            crate::key_encode::key_event_to_pty_bytes(key, cursor_keys)
        };
        let Some(bytes) = bytes else {
            return;
        };
        // Ownership rides with the write: a pty another device is driving takes
        // the keystroke rather than the child.
        if !self.write_into_focused_pty(&bytes) {
            return;
        }
        self.terminal_selection = None;
        if let Some(id) = self.selected_terminal_surface_id() {
            self.engine.note_pty_input(&id);
        }
    }

    /// Activate the focused tab of the Center pane's selected agent; `on_dormant`
    /// tells launch from the fullscreen toggle, and `view` marks a fullscreen-seeking launch.
    pub(crate) fn activate_center_agent(
        &mut self,
        on_dormant: OnDormant,
        view: LaunchView,
    ) -> Result<()> {
        if !matches!(self.center_mode, CenterMode::Agent) {
            return Ok(());
        }
        // A row this surface does not drive is only looked at: its card,
        // maximized by the fullscreen-seeking gestures, and nothing started.
        if self.agent_row_card().is_some() {
            self.focus = FocusPane::Center;
            if view == LaunchView::Fullscreen {
                self.fullscreen_overlay = FullscreenOverlay::Agent;
            }
            return Ok(());
        }
        if self.focused_surface() == SessionSurface::Terminal {
            // A terminal is never launched by focus: it exists while it runs.
            // Fullscreen shows the one with focus, and nothing else happens.
            if self.selected_terminal_surface_client().is_some() {
                self.reset_pty_scrollback();
                self.focus = FocusPane::Center;
                if view == LaunchView::Fullscreen {
                    self.input_target = InputTarget::Terminal;
                    self.fullscreen_overlay = FullscreenOverlay::Terminal;
                    let exit_key = self.bindings.label_for(Action::ToggleFullscreen);
                    self.set_info(format!(
                        "Fullscreen terminal. Keys go straight to it. Press {exit_key} to minimize."
                    ));
                }
            }
            return Ok(());
        }
        let Some(session_id) = self.selected_session().map(|s| s.id.clone()) else {
            let n = self.bindings.label_for(Action::NewAgent);
            self.set_error(format!(
                "No agent selected. Press \"{n}\" to create a new one."
            ));
            return Ok(());
        };
        // Activating brings the agent to the foreground, so refresh its PR status.
        self.engine.spawn_foreground_pr_check(&session_id);
        // Resolve the focused tab so activation acts on the visible tab.
        let tab_id = self.focused_tab_id(&session_id);
        if self.engine.providers.contains_key(TabIdRef::new(&tab_id)) {
            self.reset_pty_scrollback();
            self.input_target = InputTarget::Agent;
            self.fullscreen_overlay = FullscreenOverlay::Agent;
            let exit_key = self.bindings.label_for(Action::ToggleFullscreen);
            self.set_info(format!(
                "Fullscreen. Keys go straight to the agent. Press {exit_key} to minimize."
            ));
        } else if !self
            .engine
            .is_slot_tab_of(SessionIdRef::new(&session_id), TabIdRef::new(&tab_id))
        {
            // A dormant extra tab launches only when the caller allows it;
            // `tab_resume_decision` decides resume inside the launch.
            if on_dormant == OnDormant::Launch {
                self.launch_focused_extra_tab(&session_id, &tab_id, view);
            } else {
                self.exit_interactive_without_launch();
            }
        } else if on_dormant == OnDormant::Launch {
            self.reconnect_selected_session(view)?;
        } else {
            self.exit_interactive_without_launch();
        }
        Ok(())
    }

    /// A fullscreen toggle landing on a dormant tab never launches it: it
    /// minimizes an open overlay, and otherwise does nothing.
    pub(super) fn exit_interactive_without_launch(&mut self) {
        if !matches!(self.fullscreen_overlay, FullscreenOverlay::None) {
            self.fullscreen_overlay = FullscreenOverlay::None;
            let focus_key = self.bindings.label_for(Action::FocusAgent);
            self.set_info(format!(
                "Minimized. The agent stays dormant; press {focus_key} to relaunch it."
            ));
        }
    }

    pub(super) fn activate_center_agent_from_mouse(&mut self) {
        // A double click maximizes only when the child has no mouse tracking or
        // the tab is dormant, so a mouse-aware child keeps its rapid click pair.
        if self
            .selected_terminal_surface_client()
            .is_some_and(dux_core::pty::PtyClient::has_mouse_mode)
        {
            return;
        }
        // Double-click is the maximize gesture, so a dormant tab launched by
        // it is fullscreen-seeking.
        if let Err(err) = self.activate_center_agent(OnDormant::Launch, LaunchView::Fullscreen) {
            self.set_error(format!("Mouse activation failed: {err}"));
        }
    }

    pub(super) fn handle_center_mouse_wheel(&mut self, mouse: MouseEvent) {
        self.focus = FocusPane::Center;
        if let CenterMode::Diff { ref mut scroll, .. } = self.center_mode {
            let delta = wheel_lines::<usize>();
            if matches!(mouse.kind, MouseEventKind::ScrollDown) {
                let max_scroll =
                    diff_max_scroll(self.last_diff_visual_lines, self.last_diff_height);
                *scroll = scroll.saturating_add(delta).min(max_scroll);
            } else if matches!(mouse.kind, MouseEventKind::ScrollUp) {
                *scroll = scroll.saturating_sub(delta);
            }
            return;
        }

        // Forward the wheel to the child when its `forward_scroll` policy or live
        // alt-screen and mouse state says so; otherwise scroll dux's own scrollback.
        let fs = self.selected_surface_forward_scroll();
        let mouse_mode = if self
            .selected_terminal_surface_client()
            .is_some_and(dux_core::pty::PtyClient::has_mouse_mode)
        {
            MouseReporting::On
        } else {
            MouseReporting::Off
        };

        if should_forward_wheel(fs, mouse_mode) {
            // Reconstruct the SGR wheel report the child expects, translated to
            // child-relative coordinates; crossterm is 0-based, SGR is 1-based.
            let cb = if matches!(mouse.kind, MouseEventKind::ScrollUp) {
                64
            } else {
                65
            };
            let screen_seq =
                format!("\x1b[<{cb};{};{}M", mouse.column + 1, mouse.row + 1).into_bytes();
            let forwarded = if let Some(term_area) = self.mouse_layout.focused_term
                && let Some(translated) =
                    crate::raw_input::translate_sgr_mouse(&screen_seq, term_area.x, term_area.y)
            {
                self.write_into_focused_pty(&translated)
            } else {
                false
            };
            if forwarded {
                // The child repaints in answer to the wheel, output the user caused,
                // so it must not read as the agent working.
                if let Some(id) = self.selected_terminal_surface_id() {
                    self.engine
                        .note_pty_pointer(&id, dux_core::pty::PointerReport::Wheel);
                }
                return;
            }
        }

        let Some(provider) = self.selected_terminal_surface_client() else {
            return;
        };
        provider.scroll(
            if matches!(mouse.kind, MouseEventKind::ScrollUp) {
                dux_core::pty::ScrollDirection::Up
            } else {
                dux_core::pty::ScrollDirection::Down
            },
            MOUSE_WHEEL_LINES,
        );
        // A wheel scroll enters and leaves scroll mode exactly as the keyboard
        // scroll keys do.
        self.note_user_scroll();
    }

    /// The OSC 8 address carried by the grid cell under a screen point, read from
    /// the last rendered snapshot; `None` when the cell has no link or links are off.
    pub(super) fn link_at_screen_point(&self, column: u16, row: u16) -> Option<&str> {
        // The snapshot must be this pane's: `snapshot_buf` keeps what was last
        // painted, so a pane without a live child still shows the previous agent's cells.
        let live = self.selected_terminal_surface_id();
        let snapshot = self.part_snapshots.get(self.focused_part());
        if live.is_none() || snapshot.last_id != live {
            return None;
        }
        self.selected_terminal_surface_client()?;
        let term_area = self.mouse_layout.focused_term?;
        let (col, row) = relative_point(term_area, column, row)?;
        let cell = snapshot.buf.cells.iter().find(|cell| {
            cell.row == row
                && col >= cell.col
                && col < cell.col + snapshot_cell_columns(cell.symbol.as_str())
        })?;
        let index = cell.link?;
        snapshot
            .buf
            .links
            .get(usize::from(index))
            .map(String::as_str)
    }

    /// Record a press dux took an interest in. Nothing opens here: the press
    /// decides, the release acts.
    pub(super) fn note_link_press(&mut self, decision: LinkPressDecision, mouse: MouseEvent) {
        // The second click of a double click selects a word, not a second visit
        // to the page; refused at press time on the cell, for both surfaces.
        let repeat = self.last_link_open.is_some_and(|(at, column, row)| {
            column == mouse.column && row == mouse.row && at.elapsed() <= DOUBLE_CLICK_THRESHOLD
        });
        if decision.suppress {
            self.focus = FocusPane::Center;
            // A withheld click is not half a double click either, so the record
            // is cleared before the next press can pair with it.
            self.last_mouse_click = None;
        }
        self.pending_link_click = Some(PendingLinkClick {
            // Only a left press can open a link, so that is the release to
            // withhold; the record still names it for the matching release.
            button: MouseButton::Left,
            surface: self.selected_terminal_surface_id(),
            part: self.focused_part(),
            uri: decision.uri,
            suppress: decision.suppress,
            open: decision.open && !repeat,
            column: mouse.column,
            row: mouse.row,
        });
    }

    /// Hand one address to the user's browser and remember where it came from,
    /// so the tail of a multi-click gesture cannot open it again.
    pub(super) fn open_link_from_grid(&mut self, uri: String, column: u16, row: u16) {
        self.last_link_open = Some((Instant::now(), column, row));
        let success = dux_core::status_text!["Opened ", n(&uri), " in your default browser."];
        self.open_url_in_browser(uri, success);
    }

    /// Drop pending-press bookkeeping wherever the press can no longer complete;
    /// the repeat-open guard goes too, since it means one link on one picture.
    pub(crate) fn retire_pending_link_click(&mut self) {
        self.pending_link_click = None;
        self.last_link_open = None;
        // The banner's press is stranded by the same events, so it retires here
        // rather than growing a lifecycle of its own.
        self.pending_pr_banner_press = None;
    }

    /// Begin forwarding a pressed mouse button to the windowed center child,
    /// returning whether it was forwarded; a modifier or failed gate leaves it to dux.
    pub(super) fn begin_center_mouse_forward(&mut self, mouse: MouseEvent) -> bool {
        if !mouse.modifiers.is_empty() {
            return false;
        }
        self.begin_center_mouse_forward_ignoring_modifiers(mouse)
    }

    /// The same forward minus the modifier gate: the Ctrl hatch's press is a plain
    /// click to the child, and a refused gate is still claimed by the caller.
    pub(super) fn begin_center_mouse_forward_ignoring_modifiers(
        &mut self,
        mouse: MouseEvent,
    ) -> bool {
        if !matches!(self.fullscreen_overlay, FullscreenOverlay::None)
            || !matches!(self.center_mode, CenterMode::Agent)
            || self.macro_bar.is_some()
            || self.resize_mode
        {
            return false;
        }
        let MouseEventKind::Down(button) = mouse.kind else {
            return false;
        };
        let Some(term_area) = self.mouse_layout.focused_term else {
            return false;
        };
        if !contains_point(term_area, mouse.column, mouse.row) {
            return false;
        }
        if self.scroll_mode_active() {
            return false;
        }
        let Some(provider) = self.selected_terminal_surface_client() else {
            return false;
        };
        if !provider.has_mouse_mode() {
            return false;
        }
        // A second button pressed mid-drag: one slot carries one lifecycle, so
        // the in-flight button is released before the new one is armed.
        if self.center_mouse_forward.is_some() {
            self.finish_center_mouse_forward(mouse);
        }
        let cb = sgr_button_code(button);
        self.focus = FocusPane::Center;
        self.center_mouse_forward = Some(cb);
        self.write_center_mouse_report(cb, b'M', mouse.column, mouse.row);
        true
    }

    /// Mid-drag motion for a forwarded button, sent only when the child asked for
    /// motion reports and clamped to the pane edge as a real emulator does.
    pub(super) fn continue_center_mouse_forward(&mut self, mouse: MouseEvent) {
        let Some(cb) = self.center_mouse_forward else {
            return;
        };
        if !self
            .selected_terminal_surface_client()
            .is_some_and(dux_core::pty::PtyClient::has_mouse_drag_mode)
        {
            return;
        }
        // Bit 32 marks a motion report carrying the held button.
        self.write_center_mouse_report(cb + 32, b'M', mouse.column, mouse.row);
    }

    /// Release of a forwarded button, always delivered and clamped to the pane
    /// edge; a child that dropped mouse tracking mid-drag gets nothing.
    pub(super) fn finish_center_mouse_forward(&mut self, mouse: MouseEvent) {
        let Some(cb) = self.center_mouse_forward.take() else {
            return;
        };
        if !self
            .selected_terminal_surface_client()
            .is_some_and(dux_core::pty::PtyClient::has_mouse_mode)
        {
            return;
        }
        self.write_center_mouse_report(cb, b'm', mouse.column, mouse.row);
    }

    /// Write one SGR mouse report to the focused center surface, clamped and
    /// rebased, stamping the pointer window so the repaint is not read as work.
    pub(super) fn write_center_mouse_report(
        &mut self,
        cb: u16,
        final_byte: u8,
        column: u16,
        row: u16,
    ) {
        let Some(term_area) = self.mouse_layout.focused_term else {
            return;
        };
        if term_area.width == 0 || term_area.height == 0 {
            return;
        }
        let column = column.clamp(term_area.x, term_area.x + term_area.width - 1);
        let row = row.clamp(term_area.y, term_area.y + term_area.height - 1);
        let screen_seq = format!(
            "\x1b[<{cb};{};{}{}",
            column + 1,
            row + 1,
            char::from(final_byte)
        )
        .into_bytes();
        let Some(translated) =
            crate::raw_input::translate_sgr_mouse(&screen_seq, term_area.x, term_area.y)
        else {
            return;
        };
        // A pointer report is a write: a device that may not type may not make
        // the child repaint either.
        if !self.write_into_focused_pty(&translated) {
            return;
        }
        if let Some(report) = dux_core::pty::decode_mouse_report(&translated)
            && let Some(id) = self.selected_terminal_surface_id()
        {
            self.engine.note_pty_pointer(&id, report);
        }
    }

    /// Handle a left-click on the agent tab strip, returning whether it landed on
    /// a tab; there is deliberately no add button, new tabs come from commands.
    pub(super) fn handle_agent_tab_strip_click(&mut self, column: u16, row: u16) -> bool {
        if let Some((tab_id, _)) = self
            .agent_tab_regions
            .iter()
            .find(|(_, rect)| contains_point(*rect, column, row))
            .map(|(id, rect)| (id.clone(), *rect))
        {
            if let Some(session_id) = self.selected_session().map(|s| s.id.clone()) {
                self.focus = FocusPane::Center;
                self.set_focused_tab(&session_id, &tab_id);
                // Selecting a tab is viewing; dragging one reorders the row.
                if self.agent_row_card().is_none() {
                    self.arm_tab_drag(&tab_id);
                }
            }
            return true;
        }
        false
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::app::test_support::*;
    use crossterm::event::KeyModifiers;

    #[test]
    fn should_forward_wheel_matrix() {
        use super::should_forward_wheel;
        // None = auto: mouse reporting alone decides. An app that asks for
        // the mouse owns the wheel whether or not it took the alt screen.
        assert!(should_forward_wheel(None, super::MouseReporting::On));
        assert!(!should_forward_wheel(None, super::MouseReporting::Off));
        // Some(true) = always forward, regardless of live signals.
        assert!(should_forward_wheel(Some(true), super::MouseReporting::Off));
        assert!(should_forward_wheel(Some(true), super::MouseReporting::On));
        // Some(false) = never forward, even when the app asks for the mouse.
        assert!(!should_forward_wheel(
            Some(false),
            super::MouseReporting::On
        ));
        assert!(!should_forward_wheel(
            Some(false),
            super::MouseReporting::Off
        ));
    }

    #[test]
    fn should_forward_page_matrix() {
        use super::should_forward_page;
        // None = auto: page keys forward in the alt screen (no mouse needed).
        assert!(should_forward_page(
            None,
            dux_core::pty::ScreenBuffer::Alternate
        ));
        assert!(!should_forward_page(
            None,
            dux_core::pty::ScreenBuffer::Primary
        ));
        // Some(true) = always forward.
        assert!(should_forward_page(
            Some(true),
            dux_core::pty::ScreenBuffer::Primary
        ));
        assert!(should_forward_page(
            Some(true),
            dux_core::pty::ScreenBuffer::Alternate
        ));
        // Some(false) = never forward, even in the alt screen.
        assert!(!should_forward_page(
            Some(false),
            dux_core::pty::ScreenBuffer::Alternate
        ));
        assert!(!should_forward_page(
            Some(false),
            dux_core::pty::ScreenBuffer::Primary
        ));
    }

    /// Scrolled back, the snapshot IS the scrolled view and its cells are
    /// viewport-relative, so the link the user can see is the link that opens
    /// and no scrollback offset is ever added to the lookup.
    #[test]
    fn a_link_in_scrollback_opens_from_the_row_the_user_can_see() {
        let mut app = test_app(default_bindings());
        install_mouse_forward_child(&mut app, "\\033[?1000h");
        let rx = recording_opener(&mut app);
        app.scroll_mode
            .insert(app.engine.sessions[0].slot_tab_id().to_string());
        install_linked_cell(&mut app, 4, 9, "P", "https://example.com/history");
        // A snapshot taken well above the live edge resolves the same point to
        // the same cell: adding the offset anywhere in the lookup moves it.
        app.part_snapshots.main.buf.scrollback_offset = 120;
        app.part_snapshots.main.buf.scrollback_total = 400;

        assert_eq!(
            app.link_at_screen_point(30, 5),
            Some("https://example.com/history"),
            "the row the user is looking at is the row that answers"
        );

        app.handle_mouse(mouse(MouseEventKind::Down(MouseButton::Left), 30, 5));
        app.handle_mouse(mouse(MouseEventKind::Up(MouseButton::Left), 30, 5));

        assert_eq!(opened_url(&rx), "https://example.com/history");
    }

    /// The buffer the hit test reads is a REUSED one: it holds whatever was
    /// last painted into it. A pane with no live child of its own is showing
    /// nothing of its own, so a click on it must find no link rather than the
    /// previous agent's.
    #[test]
    fn a_pane_with_no_live_child_of_its_own_finds_no_link() {
        let mut app = test_app(default_bindings());
        install_mouse_forward_child(&mut app, "\\033[?1000h");
        let rx = recording_opener(&mut app);
        install_linked_cell(&mut app, 4, 9, "P", "https://example.com/pr/1");
        assert!(
            app.link_at_screen_point(30, 5).is_some(),
            "test setup: the agent on screen does carry the link"
        );

        // A dormant surface: selected, with nothing running behind it, while
        // the buffer still holds the previous agent's cells.
        app.session_surface = SessionSurface::Terminal;
        app.active_terminal_id = Some("terminal-dormant".to_string());

        assert_eq!(
            app.link_at_screen_point(30, 5),
            None,
            "the cells belong to a pane that is not the one being clicked"
        );
        app.handle_mouse(mouse(MouseEventKind::Down(MouseButton::Left), 30, 5));
        app.handle_mouse(mouse(MouseEventKind::Up(MouseButton::Left), 30, 5));
        nothing_opened(&rx);
    }

    /// The lookup reads the snapshot's own interned table, so a cell pointing
    /// past its end (the emulator's 256-URI cap leaves later links unrecorded)
    /// resolves to nothing rather than to somebody else's address, and a
    /// rebuilt table is read fresh.
    #[test]
    fn the_link_lookup_follows_the_snapshots_own_table() {
        let mut app = test_app(default_bindings());
        install_mouse_forward_child(&mut app, "");
        app.part_snapshots.main.buf.rows = 16;
        app.part_snapshots.main.buf.cols = 55;
        app.part_snapshots.main.buf.links = (0..256)
            .map(|i| format!("https://example.com/{i}"))
            .collect();
        app.part_snapshots.main.last_id = app.selected_terminal_surface_id();
        let cell = |col: u16, link: u16| crate::pty::SnapshotCell {
            row: 0,
            col,
            symbol: "x".into(),
            fg: crate::pty::CellColor::Reset,
            bg: crate::pty::CellColor::Reset,
            modifier: crate::pty::CellModifier::default(),
            link: Some(link),
        };
        // The 256th interned URI is index 255; index 256 is one past the end.
        app.part_snapshots.main.buf.cells = vec![cell(0, 255), cell(1, 256)];

        assert_eq!(
            app.link_at_screen_point(21, 1),
            Some("https://example.com/255")
        );
        assert_eq!(
            app.link_at_screen_point(22, 1),
            None,
            "a cell pointing past the table must resolve to nothing"
        );

        // A rebuild replaces the table; the same cell now names the new address.
        app.part_snapshots.main.buf.links = vec!["https://example.com/rebuilt".to_string()];
        app.part_snapshots.main.buf.cells = vec![cell(0, 0)];
        assert_eq!(
            app.link_at_screen_point(21, 1),
            Some("https://example.com/rebuilt")
        );
    }

    /// The jump-to-top half. `set_pty_scrollback_max` is a third, separate call
    /// site, and it is the one a user reaches for to read the start of a long
    /// build log.
    #[test]
    fn a_real_jump_to_top_key_enters_scroll_mode() {
        let mut app = app_with_history_at_the_live_edge();
        app.input_target = InputTarget::None;
        app.focus = FocusPane::Center;
        app.center_mode = CenterMode::Agent;

        let combo = app
            .bindings
            .first_key_reaching(Action::ScrollToTop, |_| true)
            .expect("ScrollToTop has a binding");
        app.handle_center_key(press(combo)).expect("center key");

        assert!(
            app.selected_terminal_surface_client()
                .unwrap()
                .scrollback_offset()
                > 0,
            "the key must have moved the view (otherwise this proves nothing)"
        );
        assert!(
            app.scroll_mode_active(),
            "jumping to the top of the scrollback must ENTER scroll mode"
        );
    }

    /// The non-interactive wheel path forwards the same SGR report through a
    /// different function, so it needs the same stamp.
    #[test]
    fn a_wheel_forwarded_outside_interactive_mode_stamps_the_pointer_window() {
        let mut app = test_app(default_bindings());
        install_mouse_layout(&mut app);
        fill_and_select_l30(&mut app);
        set_forward_scroll(&mut app, ForwardScroll::Always);
        let slot_tab = app.engine.sessions[0].slot_tab_id().to_string();

        app.handle_center_mouse_wheel(MouseEvent {
            kind: MouseEventKind::ScrollUp,
            column: 30,
            row: 5,
            modifiers: crossterm::event::KeyModifiers::NONE,
        });

        assert!(
            !app.engine.pty_input.contains_key(&slot_tab),
            "a wheel is never typing, on any path"
        );
        assert!(
            app.engine.recent_pointer_input(&slot_tab),
            "the non-interactive wheel path must stamp the pointer window too"
        );
    }

    /// The plain-char globals type instead of firing: `?` must not open help,
    /// and the bracket keys must be forwarded rather than resolved.
    #[test]
    fn question_mark_and_brackets_type_into_a_live_agent() {
        let mut app = app_with_minimized_typeable_agent();
        let session_id = app.engine.sessions[0].id.clone();
        let slot_tab = app.engine.sessions[0].slot_tab_id().to_string();

        for ch in ['?', '[', ']'] {
            app.engine.pty_input.remove(&session_id);
            tap_center(&mut app, KeyCode::Char(ch), KeyModifiers::NONE);
            assert!(
                app.engine.pty_input.contains_key(&slot_tab),
                "{ch:?} must be forwarded to the agent while typeable"
            );
        }
        assert!(
            app.help_scroll.is_none(),
            "? while typeable must type, not open the help overlay"
        );
    }

    /// Ctrl-g maximizes the live, typeable pane: the toggle's up half.
    #[test]
    fn ctrl_g_maximizes_a_live_typeable_pane() {
        let mut app = app_with_minimized_typeable_agent();

        tap_center(&mut app, KeyCode::Char('g'), KeyModifiers::CONTROL);

        assert_eq!(app.input_target, InputTarget::Agent);
        assert_eq!(app.fullscreen_overlay, FullscreenOverlay::Agent);
    }
}
