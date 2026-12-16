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
        if self.handle_dormant_card_key(key) {
            return true;
        }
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
            Action::StartNewConversation => self.start_new_conversation_in_focused_tab(),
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
            Action::ShowHeldBackVariables => self.show_held_back_variables(),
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
    use crate::app::{ConfirmFocus, LeftItem, PromptState};
    use crate::model::PrState;
    use crate::pty::PtyClient;
    use crossterm::event::KeyModifiers;
    use dux_core::ids::TabId;
    use ratatui::backend::TestBackend;
    use ratatui::layout::Rect;
    use std::fmt::Write as _;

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
    #[test]
    fn mouse_double_click_center_agent_pane_opens_fullscreen() {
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

        app.handle_mouse(mouse(MouseEventKind::Down(MouseButton::Left), 30, 5));
        app.handle_mouse(mouse(MouseEventKind::Down(MouseButton::Left), 30, 5));

        assert_eq!(app.focus, FocusPane::Center);
        assert_eq!(app.input_target, InputTarget::Agent);
        assert_eq!(app.fullscreen_overlay, FullscreenOverlay::Agent);
    }

    /// A double click never steals clicks from a mouse-aware child: with
    /// mouse tracking on, both clicks are forwarded to the child and the
    /// pane stays minimized.
    #[test]
    fn mouse_double_click_does_not_maximize_a_mouse_mode_child() {
        let mut app = test_app(default_bindings());
        install_mouse_layout(&mut app);
        app.selected_left = 1;
        app.center_mode = CenterMode::Agent;
        app.focus = FocusPane::Center;
        app.engine.providers.insert(
            TabId::new("session-1-slot"),
            PtyClient::spawn(
                "sh",
                &[
                    "-c".to_string(),
                    "printf '\\033[?1000h'; sleep 5".to_string(),
                ],
                std::path::Path::new("."),
                10,
                10,
                100,
            )
            .expect("spawn pty"),
        );
        // Wait for the child's mouse-tracking DECSET to be parsed.
        let mut mouse_mode = false;
        for _ in 0..200 {
            if app
                .selected_terminal_surface_client()
                .is_some_and(dux_core::pty::PtyClient::has_mouse_mode)
            {
                mouse_mode = true;
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(10));
        }
        assert!(
            mouse_mode,
            "test setup: the child must have mouse tracking on"
        );

        app.handle_mouse(mouse(MouseEventKind::Down(MouseButton::Left), 30, 5));
        app.handle_mouse(mouse(MouseEventKind::Down(MouseButton::Left), 30, 5));

        assert_eq!(
            app.focus,
            FocusPane::Center,
            "the clicks still focus the pane"
        );
        assert_eq!(
            app.fullscreen_overlay,
            FullscreenOverlay::None,
            "a mouse-aware child owns its clicks, so a double click must not maximize"
        );
        assert_eq!(app.input_target, InputTarget::None);
    }

    // -- Windowed click forwarding to a mouse-aware child --

    /// A plain left click inside the windowed pane of a `?1000h` child is
    /// focused AND forwarded as a translated SGR press, stamped as a pointer
    /// report, and a rapid second click is just a second forwarded click,
    /// never a maximize.
    #[test]
    fn windowed_click_on_a_mouse_mode_child_forwards_the_translated_press() {
        let mut app = test_app(default_bindings());
        install_mouse_forward_child(&mut app, "\\033[?1000h");
        app.focus = FocusPane::Left;

        // focused_term is (21,1,55,16); a click at screen (30,5) translates to
        // child cell (10,5) in 1-based SGR coordinates.
        app.handle_mouse(mouse(MouseEventKind::Down(MouseButton::Left), 30, 5));

        assert_eq!(app.focus, FocusPane::Center, "the click still focuses");
        assert_eq!(
            app.center_mouse_forward,
            Some(0),
            "the press must arm the forwarding drag state"
        );
        let slot_tab = app.engine.sessions[0].slot_tab_id().to_string();
        assert!(
            app.engine.pty_pointer.contains_key(&slot_tab),
            "a forwarded press must stamp the pointer window, not typing"
        );
        wait_for_forwarded_echo(&app, "[<0;10;5M");

        app.handle_mouse(mouse(MouseEventKind::Up(MouseButton::Left), 30, 5));
        assert_eq!(app.center_mouse_forward, None);
        wait_for_forwarded_echo(&app, "[<0;10;5m");

        // The rapid second click: forwarded again, no maximize.
        app.handle_mouse(mouse(MouseEventKind::Down(MouseButton::Left), 30, 5));
        app.handle_mouse(mouse(MouseEventKind::Up(MouseButton::Left), 30, 5));
        let rendered = wait_for_forwarded_echo(&app, "[<0;10;5m^[[<0;10;5M");
        assert_eq!(
            app.fullscreen_overlay,
            FullscreenOverlay::None,
            "a double click on a mouse-mode child is two forwarded clicks, not a maximize; got {rendered:?}"
        );
        assert_eq!(app.input_target, InputTarget::None);
    }

    /// With button-drag tracking (`?1002h`) on, dragging a held button sends
    /// motion reports (button + 32), clamped to the pane edge mid-drag.
    #[test]
    fn windowed_drag_sends_motion_reports_to_a_drag_tracking_child() {
        let mut app = test_app(default_bindings());
        install_mouse_forward_child(&mut app, "\\033[?1002h");

        app.handle_mouse(mouse(MouseEventKind::Down(MouseButton::Left), 30, 5));
        app.handle_mouse(mouse(MouseEventKind::Drag(MouseButton::Left), 35, 6));
        wait_for_forwarded_echo(&app, "[<32;15;6M");

        // A drag that leaves the pane is clamped to the edge, like xterm.
        app.handle_mouse(mouse(MouseEventKind::Drag(MouseButton::Left), 0, 0));
        wait_for_forwarded_echo(&app, "[<32;1;1M");

        app.handle_mouse(mouse(MouseEventKind::Up(MouseButton::Left), 35, 6));
        wait_for_forwarded_echo(&app, "[<0;15;6m");
    }

    /// A click-only (`?1000h`) child gets presses and releases but NO motion
    /// reports: a real emulator would never send it any.
    #[test]
    fn windowed_drag_sends_no_motion_to_a_click_only_child() {
        let mut app = test_app(default_bindings());
        install_mouse_forward_child(&mut app, "\\033[?1000h");

        app.handle_mouse(mouse(MouseEventKind::Down(MouseButton::Left), 30, 5));
        app.handle_mouse(mouse(MouseEventKind::Drag(MouseButton::Left), 35, 6));
        app.handle_mouse(mouse(MouseEventKind::Up(MouseButton::Left), 35, 6));

        let rendered = wait_for_forwarded_echo(&app, "[<0;15;6m");
        assert!(
            !rendered.contains("[<32;"),
            "a 1000-only child must receive no motion reports; got {rendered:?}"
        );
    }

    /// The RELEASE must always be delivered, even when the pointer left the
    /// pane: its coordinates clamp to the pane edge. (Deleting the clamp
    /// makes the translation reject the out-of-pane coordinates and drop the
    /// release, leaving the child with a stuck button, so this test fails.)
    #[test]
    fn windowed_release_outside_the_pane_is_clamped_and_delivered() {
        let mut app = test_app(default_bindings());
        install_mouse_forward_child(&mut app, "\\033[?1000h");

        app.handle_mouse(mouse(MouseEventKind::Down(MouseButton::Left), 30, 5));
        wait_for_forwarded_echo(&app, "[<0;10;5M");

        // (0,0) is far outside focused_term (21,1,55,16): clamped to the pane's
        // top-left content cell, which is (1,1) in child coordinates.
        app.handle_mouse(mouse(MouseEventKind::Up(MouseButton::Left), 0, 0));

        assert_eq!(
            app.center_mouse_forward, None,
            "the release must disarm the forwarding state"
        );
        wait_for_forwarded_echo(&app, "[<0;1;1m");
    }

    /// A modified click (Shift/Alt/Ctrl held) is NOT forwarded: it stays
    /// dux's host-selection story, exactly as in a real emulator.
    #[test]
    fn windowed_modified_click_is_not_forwarded() {
        let mut app = test_app(default_bindings());
        install_mouse_forward_child(&mut app, "\\033[?1000h");
        app.focus = FocusPane::Left;

        app.handle_mouse(MouseEvent {
            kind: MouseEventKind::Down(MouseButton::Left),
            column: 30,
            row: 5,
            modifiers: KeyModifiers::SHIFT,
        });

        assert_eq!(app.focus, FocusPane::Center, "the click still focuses");
        assert_eq!(app.center_mouse_forward, None);
        std::thread::sleep(std::time::Duration::from_millis(300));
        let rendered = forwarded_echo(&app);
        assert!(
            !rendered.contains("[<"),
            "a modified click must not reach the child; got {rendered:?}"
        );
    }

    /// A child without mouse tracking keeps today's behavior: the click only
    /// focuses the pane and nothing reaches the PTY.
    #[test]
    fn windowed_click_on_a_child_without_mouse_mode_only_focuses() {
        let mut app = test_app(default_bindings());
        install_mouse_forward_child(&mut app, "");
        app.focus = FocusPane::Left;

        app.handle_mouse(mouse(MouseEventKind::Down(MouseButton::Left), 30, 5));

        assert_eq!(app.focus, FocusPane::Center);
        assert_eq!(app.center_mouse_forward, None);
        std::thread::sleep(std::time::Duration::from_millis(300));
        let rendered = forwarded_echo(&app);
        assert!(
            !rendered.contains("[<"),
            "no mouse mode means no forwarded reports; got {rendered:?}"
        );
    }

    /// While scrolled back the scroll vocabulary owns the pane, so a click is
    /// not forwarded (it would land on cells the child is not showing).
    #[test]
    fn windowed_click_is_not_forwarded_while_scrolled_back() {
        let mut app = test_app(default_bindings());
        install_mouse_forward_child(&mut app, "\\033[?1000h");
        app.scroll_mode
            .insert(app.engine.sessions[0].slot_tab_id().to_string());

        app.handle_mouse(mouse(MouseEventKind::Down(MouseButton::Left), 30, 5));

        assert_eq!(app.center_mouse_forward, None);
        std::thread::sleep(std::time::Duration::from_millis(300));
        let rendered = forwarded_echo(&app);
        assert!(
            !rendered.contains("[<"),
            "a scrolled-back pane must not forward clicks; got {rendered:?}"
        );
    }

    /// The cell beside the link is an ordinary cell, and an ordinary click on a
    /// mouse-tracking child is still the child's.
    #[test]
    fn windowed_click_on_an_unlinked_cell_is_forwarded_as_before() {
        let mut app = test_app(default_bindings());
        install_mouse_forward_child(&mut app, "\\033[?1000h");
        let rx = recording_opener(&mut app);
        install_linked_cell(&mut app, 4, 9, "P", "https://example.com/pr/1");

        // One column to the right of the linked cell.
        app.handle_mouse(mouse(MouseEventKind::Down(MouseButton::Left), 31, 5));

        assert_eq!(app.center_mouse_forward, Some(0));
        wait_for_forwarded_echo(&app, "[<0;11;5M");
        nothing_opened(&rx);
    }

    /// Middle and right buttons forward with their SGR codes (1 and 2).
    #[test]
    fn windowed_middle_and_right_clicks_forward_their_button_codes() {
        let mut app = test_app(default_bindings());
        install_mouse_forward_child(&mut app, "\\033[?1000h");

        app.handle_mouse(mouse(MouseEventKind::Down(MouseButton::Right), 30, 5));
        app.handle_mouse(mouse(MouseEventKind::Up(MouseButton::Right), 30, 5));
        wait_for_forwarded_echo(&app, "[<2;10;5M");
        wait_for_forwarded_echo(&app, "[<2;10;5m");

        app.handle_mouse(mouse(MouseEventKind::Down(MouseButton::Middle), 30, 5));
        app.handle_mouse(mouse(MouseEventKind::Up(MouseButton::Middle), 30, 5));
        wait_for_forwarded_echo(&app, "[<1;10;5M");
        wait_for_forwarded_echo(&app, "[<1;10;5m");
    }

    /// Resize mode suspends the pane for the mouse exactly as it does for
    /// keys: a click inside the agent area in resize mode is NOT forwarded.
    #[test]
    fn windowed_click_is_not_forwarded_in_resize_mode() {
        let mut app = test_app(default_bindings());
        install_mouse_forward_child(&mut app, "\\033[?1000h");
        app.resize_mode = true;

        app.handle_mouse(mouse(MouseEventKind::Down(MouseButton::Left), 30, 5));

        assert_eq!(app.center_mouse_forward, None);
        std::thread::sleep(std::time::Duration::from_millis(300));
        let rendered = forwarded_echo(&app);
        assert!(
            !rendered.contains("[<"),
            "a click in resize mode must not reach the child; got {rendered:?}"
        );
    }

    /// A SECOND button pressed mid-drag releases the in-flight button before
    /// arming the new one: the single-slot forward state can carry one
    /// lifecycle, and silently overwriting it stranded the first button as
    /// held forever on the child.
    #[test]
    fn a_second_button_pressed_mid_drag_releases_the_first() {
        let mut app = test_app(default_bindings());
        install_mouse_forward_child(&mut app, "\\033[?1000h");

        app.handle_mouse(mouse(MouseEventKind::Down(MouseButton::Left), 30, 5));
        wait_for_forwarded_echo(&app, "[<0;10;5M");

        app.handle_mouse(mouse(MouseEventKind::Down(MouseButton::Right), 31, 5));

        assert_eq!(
            app.center_mouse_forward,
            Some(2),
            "the new press must own the forward slot"
        );
        // The left button's release lands at the new press's position,
        // BEFORE the right button's press.
        wait_for_forwarded_echo(&app, "[<0;11;5m^[[<2;11;5M");
    }

    /// A child that dropped mouse tracking MID-DRAG no longer wants any
    /// report: the release writes nothing and the state just clears
    /// (writing it anyway would type raw SGR bytes at the replacement app).
    #[test]
    fn release_is_not_written_when_the_child_dropped_mouse_mode_mid_drag() {
        let mut app = test_app(default_bindings());
        let slot_tab = app.engine.sessions[0].slot_tab_id().to_string();
        // Enable tracking, swallow the 10-byte press report, then DISABLE
        // tracking, then echo everything else: the release (if wrongly
        // written) would render as visible `^[[<0;10;5m` text.
        let cmd = "stty raw -echo; printf '\\033[?1000h'; head -c 10 >/dev/null; \
                   printf '\\033[?1000l'; exec cat -v"
            .to_string();
        let client = PtyClient::spawn(
            "/bin/sh",
            &["-c".to_string(), cmd],
            std::path::Path::new("."),
            24,
            80,
            100,
        )
        .expect("spawn pty");
        app.engine
            .providers
            .insert(TabId::new(slot_tab.clone()), client);
        app.selected_left = 1;
        app.session_surface = SessionSurface::Agent;
        app.center_mode = CenterMode::Agent;
        install_mouse_layout(&mut app);
        for _ in 0..400 {
            if app
                .selected_terminal_surface_client()
                .is_some_and(dux_core::pty::PtyClient::has_mouse_mode)
            {
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(10));
        }
        assert!(
            app.selected_terminal_surface_client()
                .is_some_and(dux_core::pty::PtyClient::has_mouse_mode),
            "the child never enabled mouse tracking"
        );

        // The press ("\\x1b[<0;10;5M", 10 bytes) is swallowed by `head`,
        // after which the child turns tracking off.
        app.handle_mouse(mouse(MouseEventKind::Down(MouseButton::Left), 30, 5));
        for _ in 0..400 {
            if app
                .selected_terminal_surface_client()
                .is_some_and(|p| !p.has_mouse_mode())
            {
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(10));
        }
        assert!(
            app.selected_terminal_surface_client()
                .is_some_and(|p| !p.has_mouse_mode()),
            "the child never dropped mouse tracking"
        );

        app.handle_mouse(mouse(MouseEventKind::Up(MouseButton::Left), 30, 5));

        assert_eq!(
            app.center_mouse_forward, None,
            "the release must still disarm the forwarding state"
        );
        std::thread::sleep(std::time::Duration::from_millis(300));
        let rendered = forwarded_echo(&app);
        assert!(
            !rendered.contains("[<0;10;5m"),
            "no release report may reach a child that dropped tracking; got {rendered:?}"
        );
    }

    #[test]
    fn mouse_double_click_center_from_left_pane_opens_fullscreen() {
        let mut app = test_app(default_bindings());
        install_mouse_layout(&mut app);
        app.selected_left = 1;
        app.center_mode = CenterMode::Agent;
        app.focus = FocusPane::Left;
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

        // First click focuses the center pane (from Left).
        app.handle_mouse(mouse(MouseEventKind::Down(MouseButton::Left), 30, 5));
        assert_eq!(app.focus, FocusPane::Center);
        assert_eq!(app.fullscreen_overlay, FullscreenOverlay::None);

        // Second click completes the double-click and activates fullscreen.
        app.handle_mouse(mouse(MouseEventKind::Down(MouseButton::Left), 30, 5));
        assert_eq!(app.input_target, InputTarget::Agent);
        assert_eq!(app.fullscreen_overlay, FullscreenOverlay::Agent);
    }

    /// Spawn a real child that prints enough lines to build alacritty history,
    /// wait until the child has printed EVERYTHING, and only then seed the
    /// scrollback offset to `lines`.
    ///
    /// Waiting is the whole point. `seq` is line buffered on a terminal, so its
    /// 200 lines arrive as many small writes, and both `set_scrollback` and
    /// `scroll` CLAMP to the history that exists at the instant they run: a seed
    /// taken mid-stream and the wheel step the caller makes right after it clamp
    /// against different, still-growing histories and disagree. Seeding after
    /// the stream is over means both calls clamp against the same, final
    /// history.
    ///
    /// The child therefore prints a sentinel with NO trailing newline after the
    /// numbers, so its cursor parks at a position no earlier write can produce
    /// (every `seq` line ends in a newline and leaves the cursor at column 0).
    /// `wait_for_agent_cursor` blocking on that position proves the whole
    /// stream ahead of it was ingested, and `sleep` then keeps the PTY silent,
    /// so 200 lines of history are all present before anything is seeded.
    /// That guarantee rests on the tail of the command staying SILENT: anything
    /// printed after the sentinel would move the cursor off the awaited
    /// position, and the failure would surface as a confusing
    /// `wait_for_agent_cursor` timeout rather than as "the sentinel is no longer
    /// the last thing written".
    fn install_scrolled_pty(app: &mut App, lines: usize) {
        let slot_tab = app.engine.sessions[0].slot_tab_id().to_string();
        let args = vec![
            "-c".to_string(),
            "seq 1 200; printf READY; sleep 30".to_string(),
        ];
        let client = PtyClient::spawn("/bin/sh", &args, std::path::Path::new("."), 24, 80, 1000)
            .expect("spawn pty");
        app.engine
            .providers
            .insert(TabId::new(slot_tab.clone()), client);
        app.session_surface = SessionSurface::Agent;

        // Last row of the 24-row grid, just past the 5-character sentinel.
        crate::app::test_support::wait_for_agent_cursor(app, 23, 5);

        let provider = app
            .selected_terminal_surface_client()
            .expect("provider for selected session");
        provider.set_scrollback(lines);
        assert_eq!(
            provider.scrollback_offset(),
            lines,
            "the seed itself failed: the PTY did not have {lines} rows of \
             history to scroll back into, so any assertion about the wheel \
             step past this point would be measuring the clamp instead"
        );
    }

    // -- A selection must follow its TEXT, not its screen row --

    /// One wheel tick over the inline PTY pane scrolls the LOCAL scrollback by
    /// exactly `MOUSE_WHEEL_LINES` (3), not 1. The child (`sh`) has no mouse
    /// tracking and no alt screen, so the wheel takes the local-scroll branch.
    #[test]
    fn mouse_wheel_over_pty_pane_scrolls_three_lines_per_tick() {
        let mut app = test_app(default_bindings());
        install_mouse_layout(&mut app);
        install_scrolled_pty(&mut app, 10);

        // (30, 5) is inside the center pane / agent terminal area.
        app.handle_mouse(mouse(MouseEventKind::ScrollUp, 30, 5));

        let offset = app
            .selected_terminal_surface_client()
            .expect("provider")
            .scrollback_offset();
        // LITERAL 13, not `10 + MOUSE_WHEEL_LINES`: asserting against the
        // constant would track any change to it and never fail, pinning
        // nothing. Three lines per tick is the contract.
        assert_eq!(
            offset, 13,
            "a wheel tick must scroll exactly 3 lines further back"
        );
    }

    /// The same 3-line wheel step must hold on the (non-interactive) fullscreen
    /// PTY surface, which routes through the same `handle_center_mouse_wheel`
    /// via `mouse_target`'s fullscreen branch.
    #[test]
    fn mouse_wheel_in_fullscreen_pty_scrolls_three_lines_per_tick() {
        let mut app = test_app(default_bindings());
        install_mouse_layout(&mut app);
        install_scrolled_pty(&mut app, 10);
        app.fullscreen_overlay = FullscreenOverlay::Agent;

        app.handle_mouse(mouse(MouseEventKind::ScrollUp, 30, 5));

        let offset = app
            .selected_terminal_surface_client()
            .expect("provider")
            .scrollback_offset();
        // Literal 13 for the same reason as the inline-pane test above.
        assert_eq!(
            offset, 13,
            "the fullscreen surface shares the 3-line wheel step"
        );
    }

    // -- Maximized (fullscreen) surfaces must not answer windowed geometry --
    //
    // These tests deliberately RENDER into a `TestBackend` instead of using
    // `install_mouse_layout`. The synthetic fixture records no tab regions at
    // all and hand-picks divider columns, so it cannot reproduce the bug:
    // the stale rects only exist because a real frame recorded them.

    /// A tab strip an agent row drew leaves no clickable rects once a project
    /// terminal row is selected: a click where the pills used to be reaches the
    /// terminal's pane instead of being swallowed.
    #[test]
    fn a_terminal_row_takes_the_clicks_an_agent_s_tab_strip_left_behind() {
        let mut app = test_app(default_bindings());
        let session_id = app.engine.sessions[0].id.clone();
        seed_input_tab(&mut app, &session_id, "tab-2", "claude", 1);
        app.center_mode = CenterMode::Agent;
        let mut terminal = test_terminal();
        draw_frame(&mut app, &mut terminal);
        let (_, pills) = app
            .agent_tab_regions
            .first()
            .cloned()
            .expect("the agent's strip is drawn");
        assert!(
            !pills.is_empty() && pills.width > 0,
            "test premise: the agent's strip published a pill"
        );

        app.engine
            .create_standalone_terminal(24, 80)
            .expect("a standalone terminal");
        app.rebuild_left_items();
        let row = app
            .left_items()
            .iter()
            .position(|item| matches!(item, LeftItem::Terminal(_)))
            .expect("the terminal's row");
        app.select_left_agent_item(row);
        draw_frame(&mut app, &mut terminal);
        assert!(
            app.agent_tab_regions.is_empty(),
            "a terminal row draws no agent tabs, so no pill stays clickable"
        );

        let term = app
            .mouse_layout
            .focused_term
            .expect("the terminal row draws its grid");
        assert_eq!(
            pills.y + 1,
            term.y,
            "test premise: the stale pill row is the terminal's top border, \
             {pills:?} {term:?}"
        );
        let column = pills.x + pills.width / 2;
        app.focus = FocusPane::Left;

        app.handle_mouse(mouse(
            MouseEventKind::Down(MouseButton::Left),
            column,
            pills.y,
        ));

        assert_eq!(
            app.focus,
            FocusPane::Center,
            "the click reaches the terminal's pane rather than a pill that is no longer drawn"
        );
        assert!(app.tab_drag.is_none(), "no pill drag starts under it");
    }

    /// A tab strip an agent row drew leaves no clickable rects once the centre
    /// pane shows a diff: a click where the pills used to be neither switches
    /// the hidden agent's tab nor starts a tab drag.
    #[test]
    fn a_diff_in_the_centre_pane_takes_the_clicks_an_agent_s_tab_strip_left_behind() {
        let mut app = test_app(default_bindings());
        let session_id = app.engine.sessions[0].id.clone();
        seed_input_tab(&mut app, &session_id, "tab-2", "claude", 1);
        app.center_mode = CenterMode::Agent;
        let mut terminal = test_terminal();
        draw_frame(&mut app, &mut terminal);
        let focused = app.focused_tab_id(&session_id);
        let (other_tab, pills) = app
            .agent_tab_regions
            .iter()
            .find(|(tab_id, _)| *tab_id != focused)
            .cloned()
            .expect("the agent's strip draws the other tab's pill");
        assert!(pills.width > 0, "test premise: the pill has cells");

        app.center_mode = CenterMode::Diff {
            lines: std::sync::Arc::new(Vec::new()),
            scroll: 0,
            gutter_width: 0,
            worktree_path: "/tmp/worktree".to_string(),
            rel_path: "notes.md".to_string(),
        };
        draw_frame(&mut app, &mut terminal);

        app.handle_mouse(mouse(
            MouseEventKind::Down(MouseButton::Left),
            pills.x + 1,
            pills.y,
        ));

        assert_eq!(
            app.focused_tab_id(&session_id),
            focused,
            "a click where {other_tab}'s pill was must not switch the hidden agent's tab"
        );
        assert!(app.tab_drag.is_none(), "no pill drag starts under it");
        assert!(
            app.agent_tab_regions.is_empty(),
            "a diff draws no tab strip, so no pill stays clickable"
        );
    }

    /// The INPUT half of the same defence: the `windowed` gate on the tab
    /// hit-test.
    ///
    /// The renderer clearing the registry is what makes this unreachable
    /// today, so a test that lets the clear happen proves nothing about the
    /// gate: with the registry empty the hit-test returns `false` whatever the
    /// gate says. So the rects are deliberately put BACK after the maximized
    /// frame, standing in for "some future path reaches the tab hit-test" that
    /// the guard's own comment names.
    #[test]
    fn click_inside_maximized_agent_switches_no_tab() {
        let mut app = test_app(default_bindings());
        let session_id = app.engine.sessions[0].id.clone();
        seed_input_tab(&mut app, &session_id, "tab-2", "claude", 1);
        app.center_mode = CenterMode::Agent;

        let mut terminal = test_terminal();
        // The WINDOWED frame is what records the clickable tab rects.
        draw_frame(&mut app, &mut terminal);
        let focused_before = app.focused_tab_id(&session_id);
        let stale_regions = app.agent_tab_regions.clone();
        let (other_tab, rect) = stale_regions
            .iter()
            .find(|(id, _)| *id != focused_before)
            .cloned()
            .expect("the windowed frame records a rect for the unfocused tab");

        app.fullscreen_overlay = FullscreenOverlay::Agent;
        draw_frame(&mut app, &mut terminal);
        // Put clickable tab geometry back inside the maximized surface, so the
        // click really does reach the hit-test and the `windowed` gate is the
        // only thing standing in front of it. The windowed strip's own rect sits
        // above the surface now that it is one row tall.
        let term = app
            .mouse_layout
            .focused_term
            .expect("the maximized surface records its terminal area");
        let rect = Rect::new(
            term.x + 1,
            term.y,
            rect.width.min(term.width.saturating_sub(1)),
            1,
        );
        app.agent_tab_regions = vec![(other_tab.clone(), rect)];
        let row = rect.y;
        let col = rect.x + rect.width / 2;

        app.handle_mouse(mouse(MouseEventKind::Down(MouseButton::Left), col, row));

        assert_eq!(
            app.focused_tab_id(&session_id),
            focused_before,
            "clicking inside the maximized agent must not switch to {other_tab} through a stale tab rect"
        );
    }

    /// The maximized-surface guard must not turn dux into a client that
    /// swallows the events the agent was meant to receive. With the child in
    /// the alt screen with mouse reporting on, a wheel tick over the MAXIMIZED
    /// agent is still forwarded to it as an SGR report. `cat -v` echoes what it
    /// receives, so the child's own grid is the proof.
    #[test]
    fn wheel_over_maximized_agent_still_forwards_to_the_child() {
        let mut app = test_app(default_bindings());
        let slot_tab = app.engine.sessions[0].slot_tab_id().to_string();
        let args = vec![
            "-c".to_string(),
            "stty raw -echo; printf '\\033[?1049h\\033[?1000h'; exec cat -v".to_string(),
        ];
        let client = PtyClient::spawn("/bin/sh", &args, std::path::Path::new("."), 24, 80, 100)
            .expect("spawn pty");
        app.engine
            .providers
            .insert(TabId::new(slot_tab.clone()), client);
        app.session_surface = SessionSurface::Agent;

        // Poll until the child's own escape sequences have been parsed, rather
        // than guessing a sleep.
        let mut ready = false;
        for _ in 0..400 {
            let provider = app
                .selected_terminal_surface_client()
                .expect("provider for selected session");
            if provider.is_alt_screen() && provider.has_mouse_mode() {
                ready = true;
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(10));
        }
        assert!(
            ready,
            "the child never entered the alt screen with mouse reporting"
        );

        app.fullscreen_overlay = FullscreenOverlay::Agent;
        let mut terminal = test_terminal();
        draw_frame(&mut app, &mut terminal);
        let term = app
            .mouse_layout
            .focused_term
            .expect("the maximized surface records its terminal area");

        app.handle_mouse(mouse(MouseEventKind::ScrollUp, term.x + 5, term.y + 3));

        let mut echoed = false;
        for _ in 0..400 {
            let rendered: String = app
                .selected_terminal_surface_client()
                .expect("provider for selected session")
                .snapshot()
                .cells
                .iter()
                .map(|cell| cell.symbol.as_str())
                .collect();
            // `cat -v` renders ESC as `^[`, so the SGR wheel report reads
            // `^[[<64;col;rowM` once the child has it.
            if rendered.contains("[<64;") {
                echoed = true;
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(10));
        }
        assert!(
            echoed,
            "a wheel tick over the maximized agent must still reach the child as an SGR report"
        );
        assert_eq!(
            app.selected_terminal_surface_client()
                .expect("provider for selected session")
                .scrollback_offset(),
            0,
            "a forwarded wheel must not also scroll dux's own scrollback"
        );
    }

    #[test]
    fn ctrl_g_enters_fullscreen_from_the_center_pane() {
        let mut app = test_app(default_bindings());
        app.focus = FocusPane::Center;
        app.center_mode = CenterMode::Agent;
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

        // Ctrl+g from non-interactive center pane should enter interactive mode.
        app.handle_key(KeyEvent::new(KeyCode::Char('g'), KeyModifiers::CONTROL))
            .unwrap();

        assert_eq!(app.input_target, InputTarget::Agent);
        assert_eq!(app.fullscreen_overlay, FullscreenOverlay::Agent);
    }

    /// With extended keys on, Shift-Enter reaches the windowed child as the
    /// soft newline and every other key as its classic bytes, whether or not
    /// the child pushed Kitty flags: dux's emulator never offers them.
    #[test]
    fn the_windowed_pane_sends_classic_keys_with_shift_enter_as_a_soft_newline() {
        for prelude in ["", "\\033[>1u"] {
            let mut app = app_with_minimized_typeable_caret_child(prelude);
            app.set_extended_keys(crate::keybindings::ExtendedKeys::On);
            press_through_the_terminal(&mut app, KeyCode::Enter, KeyModifiers::SHIFT);
            press_through_the_terminal(&mut app, KeyCode::Enter, KeyModifiers::NONE);
            press_through_the_terminal(&mut app, KeyCode::Char('j'), KeyModifiers::CONTROL);
            press_through_the_terminal(&mut app, KeyCode::Char('c'), KeyModifiers::CONTROL);
            press_through_the_terminal(&mut app, KeyCode::Char('a'), KeyModifiers::NONE);
            press_through_the_terminal(&mut app, KeyCode::Esc, KeyModifiers::NONE);
            press_through_the_terminal(&mut app, KeyCode::Char('['), KeyModifiers::CONTROL);
            // Neither chord is bound, so each falls through to the child in
            // its classic form.
            press_through_the_terminal(
                &mut app,
                KeyCode::Enter,
                KeyModifiers::CONTROL | KeyModifiers::SHIFT,
            );
            press_through_the_terminal(
                &mut app,
                KeyCode::Enter,
                KeyModifiers::ALT | KeyModifiers::SHIFT,
            );
            // A Super chord has no classic form, so it types nothing.
            press_through_the_terminal(&mut app, KeyCode::Char('x'), KeyModifiers::SUPER);
            press_through_the_terminal(&mut app, KeyCode::Char('z'), KeyModifiers::NONE);
            // `cat -v` passes a line feed through, so Shift-Enter and Ctrl-j
            // each start a new row, while Enter's CR shows as `^M`.
            wait_for_grid_rows(&mut app, "READY\n^M\n^Ca^[^[^M^[^Mz");
        }
    }

    /// With extended keys off, the windowed pane sends classic bytes:
    /// Shift-Enter is a CR and Super-x types its letter.
    #[test]
    fn with_extended_keys_off_the_windowed_pane_sends_classic_bytes() {
        let mut app = app_with_minimized_typeable_caret_child("");
        press_through_the_terminal(&mut app, KeyCode::Enter, KeyModifiers::SHIFT);
        press_through_the_terminal(&mut app, KeyCode::Char('x'), KeyModifiers::SUPER);
        wait_for_grid_row(&mut app, "READY^Mx");

        // A run started from a config holding `off` reads keys the classic
        // way, and a reload to `auto` changes nothing until the next start.
        let mut started = app_with_minimized_typeable_caret_child("");
        started.engine.config.ui.extended_keys = "off".to_string();
        assert_eq!(
            started.begin_extended_keys(),
            dux_core::config::ExtendedKeysMode::Off
        );
        assert_eq!(started.extended_keys, crate::keybindings::ExtendedKeys::Off);
        let mut reloaded = started.engine.config.clone();
        reloaded.ui.extended_keys = "auto".to_string();
        started.apply_reloaded_config(reloaded);
        assert_eq!(started.extended_keys, crate::keybindings::ExtendedKeys::Off);
        assert_eq!(
            started.host_keys.mode,
            dux_core::config::ExtendedKeysMode::Off
        );
        press_through_the_terminal(&mut started, KeyCode::Enter, KeyModifiers::SHIFT);
        wait_for_grid_row(&mut started, "READY^M");
    }

    /// A child that enabled application cursor keys (DECSET 1) receives an
    /// unmodified arrow as SS3 (`ESC O A`), while a MODIFIED arrow keeps the
    /// CSI 1;m form even in application mode, exactly as xterm sends them.
    #[test]
    fn windowed_arrow_honors_the_childs_app_cursor_mode() {
        let mut app = app_with_minimized_typeable_caret_child("\\033[?1h");
        let mut app_cursor = false;
        for _ in 0..200 {
            if app
                .selected_terminal_surface_client()
                .is_some_and(dux_core::pty::PtyClient::has_app_cursor)
            {
                app_cursor = true;
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(10));
        }
        assert!(app_cursor, "test setup: the child must have DECCKM on");

        tap_center(&mut app, KeyCode::Up, KeyModifiers::NONE);
        wait_for_grid_row(&mut app, "READY^[OA");

        // A MODIFIED arrow (one that is not a dux chord: Ctrl-arrows switch
        // tabs and never reach the agent) keeps the CSI 1;m form.
        tap_center(&mut app, KeyCode::Up, KeyModifiers::SHIFT);
        wait_for_grid_row(&mut app, "READY^[OA^[[1;2A");
    }

    /// After the child turns application cursor keys back off (DECRST 1),
    /// an unmodified arrow returns to the CSI form.
    #[test]
    fn windowed_arrow_returns_to_csi_after_the_child_resets_deccm() {
        let mut app = app_with_minimized_typeable_caret_child("\\033[?1h\\033[?1l");
        assert!(
            app.selected_terminal_surface_client()
                .is_some_and(|p| !p.has_app_cursor()),
            "test setup: DECRST 1 must have turned application cursor keys off"
        );

        tap_center(&mut app, KeyCode::Up, KeyModifiers::NONE);
        wait_for_grid_row(&mut app, "READY^[[A");
    }

    /// Typed characters (capitals included) and Enter reach the PTY writer:
    /// the canonical-mode child only sees the line once the forwarded CR
    /// flushes it, so the echoed row proves every byte arrived.
    #[test]
    fn typing_reaches_the_minimized_agent_pty() {
        let mut app = app_with_minimized_typeable_agent();

        tap_center(&mut app, KeyCode::Char('H'), KeyModifiers::SHIFT);
        tap_center(&mut app, KeyCode::Char('i'), KeyModifiers::NONE);
        tap_center(&mut app, KeyCode::Enter, KeyModifiers::NONE);

        wait_for_grid_row(&mut app, "Hi");
    }

    /// Ctrl-j is the soft-newline key: it must encode as LF and flush the
    /// canonical line exactly as Enter's CR does.
    #[test]
    fn ctrl_j_reaches_the_minimized_agent_pty_as_a_line_feed() {
        let mut app = app_with_minimized_typeable_agent();

        tap_center(&mut app, KeyCode::Char('o'), KeyModifiers::NONE);
        tap_center(&mut app, KeyCode::Char('k'), KeyModifiers::NONE);
        tap_center(&mut app, KeyCode::Char('j'), KeyModifiers::CONTROL);

        wait_for_grid_row(&mut app, "ok");
    }

    /// The next-pull-request key is a dux chord only while the agent pane is
    /// not taking typing. Typed at a live agent it reaches the child the way
    /// an unbound chord does, the band stays where it was, and neither the
    /// band nor the footer offers the key; in scroll mode the same key steps
    /// the band and both offer it again.
    #[test]
    fn the_next_pull_request_key_reaches_a_typing_agent_and_steps_only_outside_typing() {
        let mut app = app_with_minimized_typeable_caret_child("");
        app.engine.agent_prs.insert(
            "session-1".to_string(),
            vec![
                found_pr("o/r", 418, PrState::Open, "First"),
                found_pr("o/r", 419, PrState::Open, "Second"),
            ],
        );
        let shown = |app: &App| app.current_pr_info().map(|pr| pr.number);
        let offers_step = |app: &App| {
            app.footer_hints_for(crate::keybindings::HintContext::Center)
                .iter()
                .any(|(_, label)| *label == "next PR")
        };
        let band = |app: &mut App| {
            let mut terminal = ratatui::Terminal::new(TestBackend::new(120, 30)).expect("terminal");
            terminal.draw(|frame| app.render(frame)).expect("draw");
            let buf = terminal.backend().buffer().clone();
            buf.content()
                .iter()
                .map(ratatui::buffer::Cell::symbol)
                .collect::<String>()
        };
        let before = shown(&app);

        tap_center(&mut app, KeyCode::Char('n'), KeyModifiers::CONTROL);
        wait_for_grid_row(&mut app, "READY^N");
        assert_eq!(shown(&app), before, "typing at the agent steps nothing");
        assert!(!offers_step(&app), "the footer must not offer the step key");
        let typing_band = band(&mut app);
        assert!(
            typing_band.contains("1/2") && !typing_band.contains("Ctrl-n next"),
            "{typing_band}"
        );

        let surface = app.selected_terminal_surface_id().expect("surface");
        app.scroll_mode.insert(surface);
        assert!(offers_step(&app), "scroll mode offers the step key again");
        assert!(band(&mut app).contains("1/2  Ctrl-n next"));
        tap_center(&mut app, KeyCode::Char('n'), KeyModifiers::CONTROL);
        assert_ne!(shown(&app), before, "outside typing the key steps the band");
    }

    /// Ctrl-c is the ONE chord the agent gets while typing minimized
    /// (decision: interrupting the agent quickly is the common intent). The
    /// forwarded 0x03 raises SIGINT in the child's foreground group, so the
    /// fixture child dying is the proof the byte arrived.
    #[test]
    fn ctrl_c_minimized_forwards_sigint_to_the_agent() {
        let mut app = app_with_minimized_typeable_agent();
        let slot_tab = app.engine.sessions[0].slot_tab_id().to_string();

        tap_center(&mut app, KeyCode::Char('c'), KeyModifiers::CONTROL);

        let mut exited = false;
        for _ in 0..200 {
            if app
                .engine
                .providers
                .get_mut(TabIdRef::new(&slot_tab))
                .expect("provider")
                .try_wait()
                .is_some()
            {
                exited = true;
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(10));
        }
        assert!(
            exited,
            "the forwarded Ctrl-c must reach the child as SIGINT and end it"
        );
        assert!(
            !matches!(app.prompt, PromptState::ConfirmQuit { .. }),
            "Ctrl-c while typeable belongs to the agent, never to Quit"
        );
    }

    /// `PgUp` minimized follows the fullscreen forwarding policy: a child that
    /// owns page keys (per `forward_scroll` / the alt screen) gets the bytes.
    #[test]
    fn pgup_minimized_forwards_to_a_page_owning_child() {
        let mut app = app_with_minimized_typeable_agent();
        let slot_tab = app.engine.sessions[0].slot_tab_id().to_string();
        set_forward_scroll(&mut app, ForwardScroll::Always);

        tap_center(&mut app, KeyCode::PageUp, KeyModifiers::NONE);

        assert!(
            app.engine.pty_input.contains_key(&slot_tab),
            "PgUp must be forwarded to a page-owning child"
        );
        assert_eq!(
            app.selected_terminal_surface_client()
                .expect("provider")
                .scrollback_offset(),
            0,
            "a forwarded PgUp must not also scroll the host scrollback"
        );
    }

    /// The same key scrolls locally when the child does not own page keys.
    #[test]
    fn pgup_minimized_scrolls_locally_for_a_normal_buffer_child() {
        let mut app = app_with_minimized_typeable_agent();
        let slot_tab = app.engine.sessions[0].slot_tab_id().to_string();
        set_forward_scroll(&mut app, ForwardScroll::Never);
        let mut fill = String::new();
        for n in 0..40 {
            let _ = writeln!(fill, "L{n:02}");
        }
        feed_until_history(&mut app, &fill, 18);
        app.set_focused_pty_size((24, 80));

        tap_center(&mut app, KeyCode::PageUp, KeyModifiers::NONE);

        assert!(
            app.selected_terminal_surface_client()
                .expect("provider")
                .scrollback_offset()
                > 0,
            "PgUp must scroll dux's own scrollback for a normal-buffer child"
        );
        assert!(
            !app.engine.pty_input.contains_key(&slot_tab),
            "a local page scroll must not stamp the typing window"
        );
    }

    /// The mutation guard on the stamp: a minimized keystroke must stamp the
    /// TYPING window under the focused surface id, and never the pointer one,
    /// so typed echo is not read as the agent working and the sidebar Typing
    /// glyph fires.
    #[test]
    fn minimized_typing_stamps_the_typing_window_for_the_focused_surface() {
        let mut app = app_with_minimized_typeable_agent();
        let slot_tab = app.engine.sessions[0].slot_tab_id().to_string();

        tap_center(&mut app, KeyCode::Char('x'), KeyModifiers::NONE);

        assert!(
            app.engine.pty_input.contains_key(&slot_tab),
            "a minimized keystroke must record input for echo suppression"
        );
        assert!(
            !app.engine.recent_pointer_input(&slot_tab),
            "typing must not stamp the pointer window"
        );
    }

    #[test]
    fn ctrl_g_after_closing_tab_enters_live_sibling_without_relaunch() {
        let mut app = test_app(default_bindings());
        let session_id = app.engine.sessions[0].id.clone();
        let worktree = std::path::PathBuf::from(
            &app.engine.sessions[0]
                .managed_worktree()
                .expect("managed test session"),
        );
        insert_extra_tab(&mut app, &session_id, "tab-1");
        app.engine
            .providers
            .insert(TabId::new("tab-1"), spawn_test_provider(&worktree));
        insert_extra_tab(&mut app, &session_id, "tab-2");
        app.engine
            .providers
            .insert(TabId::new("tab-2"), spawn_test_provider(&worktree));
        app.set_focused_tab(&session_id, "tab-1");
        app.focus = FocusPane::Center;
        app.center_mode = CenterMode::Agent;

        app.prompt = PromptState::ConfirmCloseTab {
            attached: Vec::new(),
            session_id: session_id.clone(),
            tab_id: "tab-1".to_string(),
            provider_label: "Codex".to_string(),
            promoted_label: None,
            focus: ConfirmFocus::Confirm,
        };
        app.handle_key(KeyEvent::new(KeyCode::Char(' '), KeyModifiers::NONE))
            .expect("handle close");

        let in_flight_before =
            app.engine
                .is_in_flight(&dux_core::engine::InFlightKey::AgentLaunch(TabId::new(
                    "tab-2",
                )));
        assert!(!in_flight_before, "tab-2 already has a live provider");

        // Ctrl-g in the non-interactive Center pane should enter interactive
        // mode on the live sibling, not relaunch it.
        app.handle_key(KeyEvent::new(KeyCode::Char('g'), KeyModifiers::CONTROL))
            .unwrap();

        assert_eq!(app.input_target, InputTarget::Agent);
        assert_eq!(app.fullscreen_overlay, FullscreenOverlay::Agent);
        assert!(
            !app.engine
                .is_in_flight(&dux_core::engine::InFlightKey::AgentLaunch(TabId::new(
                    "tab-2"
                ))),
            "no new launch should have been dispatched for the live sibling"
        );
    }
}
