//! The top-level key ladder: the entry point, the globals a focused pane
//! defers, focus moves between the panes and routing to each pane.

use super::{
    App, CenterPart, ConfirmFocus, FocusPane, FullscreenOverlay, InputTarget, KeyDestination,
    KeyRoute, PromptState, RightSection, SessionSurface, StagedFiles,
};
use crate::keybindings::{Action, BindingScope};
use anyhow::Result;
use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};

/// Treat both crossterm's `BackTab` and explicit `Tab + Shift` as reverse-tab.
/// Some terminals deliver one form, some the other.
pub(super) fn is_reverse_tab(key: KeyEvent) -> bool {
    matches!(key.code, KeyCode::BackTab)
        || (matches!(key.code, KeyCode::Tab) && key.modifiers.contains(KeyModifiers::SHIFT))
}

impl App {
    /// The one quit path, the first-load modal's `Ctrl-c` included: confirm while anything
    /// runs or anybody else is attached here, else quit. Returns whether the loop exits.
    pub(crate) fn begin_quit(&mut self) -> bool {
        // A tab is a provider session inside its agent, so three live tabs of
        // one agent are one running agent to quit.
        let agent_count = self
            .engine
            .sessions
            .iter()
            .filter(|session| self.engine.live_tab_count(&session.id) > 0)
            .count();
        let terminal_count = self.running_companion_terminal_count();
        let attached = self.engine.attached_elsewhere();
        if agent_count + terminal_count > 0 || !attached.is_empty() {
            self.prompt = PromptState::ConfirmQuit {
                agent_count,
                terminal_count,
                attached,
                focus: ConfirmFocus::Cancel,
            };
            return false;
        }
        true
    }

    fn handle_help_key(&mut self, key: KeyEvent) -> bool {
        let Some(scroll) = self.help_scroll.as_mut() else {
            return false;
        };
        let max_help = self
            .last_help_lines
            .saturating_sub(self.last_help_height.max(1));
        if let Some(action) = self.bindings.lookup(&key, BindingScope::Help) {
            match action {
                Action::MoveDown => *scroll = (*scroll + 1).min(max_help),
                Action::MoveUp => *scroll = scroll.saturating_sub(1),
                Action::ScrollPageDown => {
                    let page = self.last_help_height.max(1);
                    *scroll = (*scroll + page).min(max_help);
                }
                Action::ScrollPageUp => {
                    let page = self.last_help_height.max(1);
                    *scroll = scroll.saturating_sub(page);
                }
                Action::ScrollToBottom => *scroll = max_help,
                Action::ScrollToTop => *scroll = 0,
                _ => {}
            }
        } else if key.code == KeyCode::Char(' ') {
            *scroll = (*scroll + 1).min(max_help);
        }
        true
    }

    fn route_key_before_bindings(&mut self, key: KeyEvent) -> Result<KeyRoute> {
        debug_assert!(
            !matches!(
                self.input_target,
                InputTarget::Agent | InputTarget::Terminal
            ),
            "handle_key should not be called in interactive mode"
        );
        if self.bindings.lookup(&key, BindingScope::Global) == Some(Action::CloseOverlay)
            && self.close_top_overlay()
        {
            return Ok(KeyRoute::Return(false));
        }
        if self.agent_filter.is_some()
            && self.focus == FocusPane::Left
            && self.handle_agent_filter_key(key)?
        {
            return Ok(KeyRoute::Return(false));
        }
        if key.code == KeyCode::Esc
            && self.focus == FocusPane::Files
            && (self.files_search_active || self.has_files_search())
        {
            self.handle_files_key(key)?;
            return Ok(KeyRoute::Return(false));
        }
        if self.handle_help_key(key) {
            return Ok(KeyRoute::Return(false));
        }
        if self.input_target == InputTarget::CommitMessage {
            self.handle_commit_input_key(key);
            return Ok(KeyRoute::Return(false));
        }
        if self.input_target == InputTarget::StartupCommand {
            self.handle_startup_command_input_key(key);
            return Ok(KeyRoute::Return(false));
        }
        Ok(KeyRoute::Continue)
    }

    fn should_defer_global_key(&self, key: &KeyEvent) -> bool {
        // A global binding that only extends the chord (Ctrl-x taking Ctrl-Alt-x)
        // yields to a focused-pane binding naming the key exactly; resize mode keeps
        // the global answer because it has no pane handler behind it.
        let focused_pane = match self.focus {
            FocusPane::Left => BindingScope::Left,
            FocusPane::Center => BindingScope::Center,
            FocusPane::Files => BindingScope::Files,
        };
        if !self.resize_mode
            && self.bindings.lookup(key, BindingScope::Global).is_some()
            && self
                .bindings
                .lookup_exact(key, BindingScope::Global)
                .is_none()
            && self.bindings.lookup_exact(key, focused_pane).is_some()
        {
            return true;
        }
        if self.bindings.lookup(key, BindingScope::Global) != Some(Action::Quit) {
            return false;
        }
        let pane_scope = match self.focus {
            FocusPane::Center => Some(BindingScope::Center),
            FocusPane::Files => Some(BindingScope::Files),
            FocusPane::Left => None,
        };
        pane_scope.is_some_and(|scope| self.bindings.lookup(key, scope).is_some())
    }

    fn focus_next_pane(&mut self) {
        let has_staged = if self.engine.staged_files.is_empty() {
            StagedFiles::Absent
        } else {
            StagedFiles::Present
        };
        let parts = self.layout_parts();
        if self.focus == FocusPane::Center
            && self.focused_part() == CenterPart::Main
            && parts.contains(&CenterPart::Dock)
        {
            // The dock is a pane of its own for Tab, between the agent and the
            // changes pane.
            self.session_surface = SessionSurface::Terminal;
        } else if self.focus == FocusPane::Files {
            if let Some(next) = self.right_section.next(has_staged) {
                self.right_section = next;
                self.clamp_files_cursor();
            } else {
                self.focus = self.focus.next();
            }
        } else {
            self.focus = self.focus.next();
            if self.focus == FocusPane::Files && self.panes.right_hidden {
                self.focus = self.focus.next();
            }
            if self.focus == FocusPane::Files {
                self.right_section = RightSection::first();
                self.clamp_files_cursor();
            } else if self.focus == FocusPane::Center {
                self.focus_center_part(parts.first().copied());
            }
        }
        self.input_target = InputTarget::None;
        self.fullscreen_overlay = FullscreenOverlay::None;
    }

    fn focus_previous_pane(&mut self) {
        let has_staged = if self.engine.staged_files.is_empty() {
            StagedFiles::Absent
        } else {
            StagedFiles::Present
        };
        let parts = self.layout_parts();
        if self.focus == FocusPane::Center
            && self.focused_part() == CenterPart::Dock
            && parts.contains(&CenterPart::Main)
        {
            self.session_surface = SessionSurface::Agent;
        } else if self.focus == FocusPane::Files {
            if let Some(previous) = self.right_section.previous() {
                self.right_section = previous;
                self.clamp_files_cursor();
            } else {
                self.focus = self.focus.previous();
                self.focus_center_part(parts.last().copied());
            }
        } else {
            self.focus = self.focus.previous();
            if self.focus == FocusPane::Files && self.panes.right_hidden {
                self.focus = self.focus.previous();
            }
            if self.focus == FocusPane::Files {
                self.right_section = RightSection::last(has_staged);
                self.clamp_files_cursor();
            } else if self.focus == FocusPane::Center {
                self.focus_center_part(parts.last().copied());
            }
        }
        self.input_target = InputTarget::None;
        self.fullscreen_overlay = FullscreenOverlay::None;
    }

    /// Give focus to `part` of the center pane, when it is one the layout draws.
    fn focus_center_part(&mut self, part: Option<CenterPart>) {
        if self.agent_row_card().is_some() {
            return;
        }
        if let Some(part) = part {
            self.session_surface = Self::part_surface(part);
        }
    }

    fn toggle_resize_mode(&mut self) {
        self.resize_mode = !self.resize_mode;
        if self.resize_mode {
            let grow = self.bindings.labels_for(Action::ResizeGrow);
            let shrink = self.bindings.labels_for(Action::ResizeShrink);
            self.set_ui_hint(format!(
                "Resize mode on: {shrink}/{grow} resize side panes."
            ));
        } else {
            self.persist_pane_widths();
            let key = self.bindings.label_for(Action::ToggleResizeMode);
            self.set_ui_hint(format!(
                "Resize mode off. Pane widths saved. Press {key} to re-enter."
            ));
        }
    }

    fn handle_global_action(&mut self, action: Action, key: KeyEvent) -> bool {
        match action {
            Action::Quit => return self.begin_quit(),
            Action::ToggleHelp => {
                self.help_scroll = self.help_scroll.is_none().then_some(0);
            }
            Action::ForceRedraw => {
                self.notes.force_redraw = true;
                self.set_ui_hint("Interface redrawn. All screen contents have been repainted.");
            }
            Action::OpenPalette => self.open_command_palette(),
            Action::FocusNext => self.focus_next_pane(),
            Action::FocusPrev => self.focus_previous_pane(),
            Action::ToggleSidebar => self.panes.left_collapsed = !self.panes.left_collapsed,
            Action::ToggleGitPane => {
                self.panes.right_collapsed = !self.panes.right_collapsed;
                if self.panes.right_collapsed && self.focus == FocusPane::Files {
                    self.focus = FocusPane::Center;
                }
            }
            Action::RemoveGitPane => self.toggle_git_pane_removed(),
            Action::ToggleResizeMode => self.toggle_resize_mode(),
            Action::CloseOverlay if self.center_typeable() && !self.scroll_mode_active() => {
                self.forward_typing_key_to_center(&key);
            }
            _ => {}
        }
        false
    }

    pub(crate) fn handle_key(&mut self, key: KeyEvent) -> Result<bool> {
        let _quiet = dux_core::folder_wait::ask_nothing();
        self.in_input_pass(Ok(false), |app| app.route_key(key))
    }

    /// Where the windowed interface sends the next key: the rungs [`Self::route_key`]
    /// dispatches on, in order, and the program a typing key types into.
    pub(super) fn key_destination(&self) -> KeyDestination {
        if self.server_log_viewer.is_some() {
            return KeyDestination::ServerLog;
        }
        if !matches!(self.prompt, PromptState::None) {
            return KeyDestination::Dialog(std::mem::discriminant(&self.prompt));
        }
        if matches!(self.fullscreen_overlay, FullscreenOverlay::StartupLog) {
            return KeyDestination::StartupLog;
        }
        if self.macro_bar.is_some() {
            return KeyDestination::MacroBar;
        }
        KeyDestination::Window {
            focus: self.focus,
            target: self.input_target,
            program: if self.keys_type_into_program() {
                self.selected_terminal_surface_id()
            } else {
                None
            },
        }
    }

    /// Whether a typing key the windowed interface reads goes to the focused
    /// part's program.
    pub(super) fn keys_type_into_program(&self) -> bool {
        self.center_typeable()
            && !self.scroll_mode_active()
            && !self.takeover_card_owns_center_key()
    }

    fn route_key(&mut self, key: KeyEvent) -> Result<bool> {
        let destination = self.key_destination();
        if destination == KeyDestination::ServerLog {
            self.handle_server_log_key(key);
            return Ok(false);
        }
        // A keystroke retires a live row drag; the close-overlay key is consumed only
        // once the gesture became a drag, so a click in progress keeps its cancel key.
        let row_drag_promoted = self.row_drag.take().is_some_and(|drag| drag.promoted);
        let tab_drag_promoted = self.tab_drag.take().is_some_and(|drag| drag.promoted);
        if (row_drag_promoted || tab_drag_promoted)
            && self.bindings.lookup(&key, BindingScope::Global) == Some(Action::CloseOverlay)
        {
            return Ok(false);
        }
        match destination {
            KeyDestination::Dialog(_) => return self.handle_prompt_key(key),
            KeyDestination::StartupLog => {
                self.handle_startup_log_viewer_key(key);
                return Ok(false);
            }
            KeyDestination::MacroBar => return Ok(self.handle_macro_bar_key(key)),
            KeyDestination::ServerLog | KeyDestination::Window { .. } => {}
        }
        match self.route_key_before_bindings(key)? {
            KeyRoute::Continue => {}
            KeyRoute::Return(should_exit) => return Ok(should_exit),
        }
        if self.route_minimized_center_key(key) {
            return Ok(false);
        }

        let defer_global = self.should_defer_global_key(&key);
        if !defer_global && let Some(action) = self.bindings.lookup(&key, BindingScope::Global) {
            return Ok(self.handle_global_action(action, key));
        }
        if self.resize_mode {
            self.handle_resize_key(key);
            return Ok(false);
        }

        match self.focus {
            FocusPane::Left => self.handle_left_key(key)?,
            FocusPane::Center => self.handle_center_key(key)?,
            FocusPane::Files => self.handle_files_key(key)?,
        }
        Ok(false)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::app::test_support::*;
    use crate::app::{CenterMode, RightSection, TextInput};
    use crate::pty::PtyClient;
    use crossterm::event::{KeyCode, KeyModifiers, MouseButton, MouseEventKind};
    use dux_core::ids::{TabId, TabIdRef};

    /// A global binding that only extends a chord gives it to the focused
    /// pane's binding naming it exactly, and keeps it where nothing does.
    #[test]
    fn a_pane_binding_naming_a_chord_exactly_wins_over_a_global_that_extends_it() {
        let ctrl_alt_x = KeyEvent::new(
            KeyCode::Char('x'),
            KeyModifiers::CONTROL | KeyModifiers::ALT,
        );
        let bindings = || {
            bindings_with_overrides(&[
                (Action::ToggleHelp, &["ctrl-x"]),
                (Action::FilterAgents, &["ctrl-alt-x"]),
            ])
        };
        let mut app = test_app(bindings());
        app.focus = FocusPane::Left;
        app.handle_key(ctrl_alt_x).unwrap();
        assert!(app.agent_filter.is_some(), "the pane's exact binding ran");
        assert_eq!(app.help_scroll, None, "the global one did not");

        let mut app = test_app(bindings());
        app.focus = FocusPane::Files;
        app.handle_key(ctrl_alt_x).unwrap();
        assert_eq!(
            app.help_scroll,
            Some(0),
            "with no exact binding in the pane the global takes the chord"
        );
    }

    /// A plain horizontal arrow does not switch tabs: with typing minimized the
    /// plain arrows belong to the agent (they type a caret move into a live
    /// one) and must never move the tab focus, live or dormant.
    #[test]
    fn a_plain_horizontal_arrow_no_longer_switches_tabs() {
        for key in [KeyCode::Right, KeyCode::Left] {
            let mut app = test_app(default_bindings());
            let session_id = app.engine.sessions[0].id.clone();
            seed_input_tab(&mut app, &session_id, "tab-2", "claude", 1);
            app.center_mode = CenterMode::Agent;
            app.focus = FocusPane::Center;

            let slot_tab = app.engine.sessions[0].slot_tab_id().to_string();
            assert_eq!(
                app.focused_tab_id(&session_id),
                slot_tab,
                "the fixture must start on the session-slot tab or this proves nothing"
            );

            app.handle_key(KeyEvent::new(key, KeyModifiers::NONE))
                .expect("handle arrow");

            assert_eq!(
                app.focused_tab_id(&session_id),
                slot_tab,
                "{key:?} must stay on the same tab: the plain arrows belong to the agent now"
            );
        }
    }

    /// The Ctrl arrows are the tab keys.
    #[test]
    fn the_ctrl_arrows_still_switch_tabs() {
        let mut app = test_app(default_bindings());
        let session_id = app.engine.sessions[0].id.clone();
        seed_input_tab(&mut app, &session_id, "tab-2", "claude", 1);
        app.center_mode = CenterMode::Agent;
        app.focus = FocusPane::Center;

        app.handle_key(KeyEvent::new(KeyCode::Right, KeyModifiers::CONTROL))
            .expect("handle ctrl-right");

        assert_eq!(
            app.focused_tab_id(&session_id),
            "tab-2",
            "Ctrl-Right must still switch tabs"
        );
    }

    #[test]
    fn focus_next_walks_the_right_pane_sections_before_leaving_it() {
        let mut app = test_app(default_bindings());
        app.focus = FocusPane::Center;

        app.handle_key(KeyEvent::new(KeyCode::Tab, KeyModifiers::NONE))
            .unwrap();
        assert_eq!(app.focus, FocusPane::Files);
        assert_eq!(app.right_section, RightSection::Unstaged);

        app.right_section = RightSection::Staged;
        app.handle_key(KeyEvent::new(KeyCode::Tab, KeyModifiers::NONE))
            .unwrap();
        assert_eq!(app.focus, FocusPane::Files);
        assert_eq!(app.right_section, RightSection::CommitInput);

        app.handle_key(KeyEvent::new(KeyCode::Tab, KeyModifiers::NONE))
            .unwrap();
        assert_eq!(app.focus, FocusPane::Left);
    }

    #[test]
    fn focus_previous_walks_the_right_pane_sections_before_leaving_it() {
        let mut app = test_app(default_bindings());
        app.focus = FocusPane::Files;
        app.right_section = RightSection::CommitInput;

        app.handle_key(KeyEvent::new(KeyCode::BackTab, KeyModifiers::SHIFT))
            .unwrap();
        assert_eq!(app.focus, FocusPane::Files);
        assert_eq!(app.right_section, RightSection::Staged);

        app.handle_key(KeyEvent::new(KeyCode::BackTab, KeyModifiers::SHIFT))
            .unwrap();
        assert_eq!(app.right_section, RightSection::Unstaged);

        app.handle_key(KeyEvent::new(KeyCode::BackTab, KeyModifiers::SHIFT))
            .unwrap();
        assert_eq!(app.focus, FocusPane::Center);
    }

    /// Tab remains dux's: it moves pane focus and must neither reach the PTY
    /// nor stamp the typing window.
    #[test]
    fn tab_still_moves_focus_and_never_reaches_the_pty() {
        let mut app = app_with_minimized_typeable_agent();
        let slot_tab = app.engine.sessions[0].slot_tab_id().to_string();

        tap_center(&mut app, KeyCode::Tab, KeyModifiers::NONE);

        assert_ne!(
            app.focus,
            FocusPane::Center,
            "Tab must keep moving focus between panes"
        );
        assert!(
            !app.engine.pty_input.contains_key(&slot_tab),
            "Tab must not be forwarded to the agent"
        );
    }

    /// Shift-Tab is the other half of the pane navigation and stays dux's too.
    #[test]
    fn shift_tab_still_moves_focus_while_typeable() {
        let mut app = app_with_minimized_typeable_agent();
        let slot_tab = app.engine.sessions[0].slot_tab_id().to_string();

        tap_center(&mut app, KeyCode::BackTab, KeyModifiers::SHIFT);

        assert_ne!(app.focus, FocusPane::Center);
        assert!(!app.engine.pty_input.contains_key(&slot_tab));
    }

    /// With `tab_reaches_agent` on, both Tab and Shift-Tab are typed into the
    /// live agent rather than moving between panes. `cat -vt` renders the tab
    /// byte as `^I` and the CSI backtab as `^[[Z`, so the echoed row is proof
    /// of the exact bytes.
    #[test]
    fn tab_and_shift_tab_reach_the_pty_when_the_option_is_on() {
        // `-t` shows a tab as `^I` in both GNU and BSD cat; GNU's `-T` does
        // not exist on macOS.
        let mut app = app_with_minimized_typeable_echo_child("", "cat -vt");
        app.engine.config.ui.tab_reaches_agent = true;

        tap_center(&mut app, KeyCode::Tab, KeyModifiers::NONE);
        wait_for_grid_row(&mut app, "READY^I");

        tap_center(&mut app, KeyCode::BackTab, KeyModifiers::SHIFT);
        wait_for_grid_row(&mut app, "READY^I^[[Z");

        // The Tab-with-Shift spelling of the same keystroke sends the same
        // bytes; ownership is decided before backtab normalization.
        tap_center(&mut app, KeyCode::Tab, KeyModifiers::SHIFT);
        wait_for_grid_row(&mut app, "READY^I^[[Z^[[Z");

        assert_eq!(
            app.focus,
            FocusPane::Center,
            "typing Tab must not move focus"
        );
    }

    /// The option only reaches the typeable center pane: Tab from the Left pane
    /// still cycles.
    #[test]
    fn tab_from_the_left_pane_still_cycles_when_the_option_is_on() {
        let mut app = app_with_minimized_typeable_agent();
        app.engine.config.ui.tab_reaches_agent = true;
        app.focus = FocusPane::Left;

        tap_center(&mut app, KeyCode::Tab, KeyModifiers::NONE);

        assert_ne!(app.focus, FocusPane::Left, "Tab must move focus off Left");
    }

    /// A dormant agent has nothing to type into, so Tab keeps cycling there
    /// even with the option on.
    #[test]
    fn tab_cycles_on_a_dormant_agent_when_the_option_is_on() {
        let mut app = app_with_minimized_typeable_agent();
        app.engine.config.ui.tab_reaches_agent = true;
        let slot_tab = app.engine.sessions[0].slot_tab_id().to_string();
        app.engine.providers.remove(TabIdRef::new(&slot_tab));
        assert!(
            !app.center_typeable(),
            "test setup: a provider-less agent must not be typeable"
        );

        tap_center(&mut app, KeyCode::Tab, KeyModifiers::NONE);

        assert_ne!(
            app.focus,
            FocusPane::Center,
            "with nothing to type into, Tab moves panes"
        );
    }

    /// The default: Tab from the typeable pane moves panes and types nothing.
    /// The option is opt-in, so this is the behavior every existing user keeps.
    #[test]
    fn tab_from_the_typeable_pane_moves_focus_while_the_option_is_off() {
        let mut app = app_with_minimized_typeable_agent();
        let slot_tab = app.engine.sessions[0].slot_tab_id().to_string();
        assert!(
            !app.engine.config.ui.tab_reaches_agent,
            "test setup: the option is off by default"
        );

        tap_center(&mut app, KeyCode::Tab, KeyModifiers::NONE);

        assert_ne!(app.focus, FocusPane::Center, "Tab must move panes");
        assert!(
            !app.engine.pty_input.contains_key(&slot_tab),
            "and must not reach the agent"
        );
    }

    /// The pane chords move focus from the typeable pane whatever the option
    /// says: they are the way out once Tab is the agent's.
    #[test]
    fn the_pane_chords_move_focus_while_typeable_in_both_modes() {
        for tab_reaches_agent in [false, true] {
            let mut app = app_with_minimized_typeable_agent();
            app.engine.config.ui.tab_reaches_agent = tab_reaches_agent;

            tap_center(&mut app, KeyCode::Char('o'), KeyModifiers::CONTROL);
            assert_ne!(
                app.focus,
                FocusPane::Center,
                "Ctrl-o must move focus (tab_reaches_agent = {tab_reaches_agent})"
            );

            let mut app = app_with_minimized_typeable_agent();
            app.engine.config.ui.tab_reaches_agent = tab_reaches_agent;

            tap_center(&mut app, KeyCode::Char('y'), KeyModifiers::CONTROL);
            assert_ne!(
                app.focus,
                FocusPane::Center,
                "Ctrl-y must move focus (tab_reaches_agent = {tab_reaches_agent})"
            );
        }
    }

    /// The Ctrl arrows keep switching tabs while the pane is typeable: chords
    /// belong to dux.
    #[test]
    fn ctrl_arrows_still_switch_tabs_while_typeable() {
        let mut app = app_with_minimized_typeable_agent();
        let session_id = app.engine.sessions[0].id.clone();
        seed_input_tab(&mut app, &session_id, "tab-2", "claude", 1);

        tap_center(&mut app, KeyCode::Right, KeyModifiers::CONTROL);

        assert_eq!(
            app.focused_tab_id(&session_id),
            "tab-2",
            "Ctrl-Right must still switch tabs while the pane is typeable"
        );
    }

    /// `q` types into a live agent from the Center pane and still quits from
    /// the Left pane. "Dux wins" cannot apply literally to plain letters.
    #[test]
    fn q_types_into_a_live_agent_but_still_quits_from_left() {
        let mut app = app_with_minimized_typeable_agent();
        let slot_tab = app.engine.sessions[0].slot_tab_id().to_string();

        tap_center(&mut app, KeyCode::Char('q'), KeyModifiers::NONE);

        assert!(
            matches!(app.prompt, PromptState::None),
            "q while typeable must not begin a quit"
        );
        assert!(
            app.engine.pty_input.contains_key(&slot_tab),
            "q while typeable must be forwarded to the agent"
        );

        app.focus = FocusPane::Left;
        tap_center(&mut app, KeyCode::Char('q'), KeyModifiers::NONE);
        assert!(
            matches!(app.prompt, PromptState::ConfirmQuit { .. }),
            "q from the Left pane must still quit (confirming, agents are live)"
        );
    }

    /// Esc with nothing to close forwards to the agent: the Global
    /// `CloseOverlay` lookup used to swallow it even when no overlay closed,
    /// so agent TUIs never saw their menu-dismiss key minimized.
    #[test]
    fn esc_with_nothing_to_close_forwards_to_the_agent() {
        let mut app = app_with_minimized_typeable_agent();
        let slot_tab = app.engine.sessions[0].slot_tab_id().to_string();

        tap_center(&mut app, KeyCode::Esc, KeyModifiers::NONE);

        assert!(
            app.engine.pty_input.contains_key(&slot_tab),
            "Esc with no overlay open must be forwarded to the agent"
        );
    }

    /// Esc with an overlay open closes it and forwards nothing: closing wins.
    #[test]
    fn esc_with_an_overlay_open_closes_it_and_forwards_nothing() {
        let mut app = app_with_minimized_typeable_agent();
        let slot_tab = app.engine.sessions[0].slot_tab_id().to_string();
        app.help_scroll = Some(0);

        tap_center(&mut app, KeyCode::Esc, KeyModifiers::NONE);

        assert!(app.help_scroll.is_none(), "Esc must close the help overlay");
        assert!(
            !app.engine.pty_input.contains_key(&slot_tab),
            "an Esc that closed an overlay must not also reach the agent"
        );
    }

    /// Keys are inert on a pane showing a dormant/exited agent: no write, no
    /// crash, no prompt. Only the explicit activate action launches.
    #[test]
    fn typing_is_inert_when_the_focused_agent_is_not_live() {
        let mut app = test_app(default_bindings());
        let slot_tab = app.engine.sessions[0].slot_tab_id().to_string();
        app.center_mode = CenterMode::Agent;
        app.focus = FocusPane::Center;
        assert!(!app.center_typeable());

        for (code, mods) in [
            (KeyCode::Char('x'), KeyModifiers::NONE),
            (KeyCode::Esc, KeyModifiers::NONE),
            (KeyCode::Backspace, KeyModifiers::NONE),
        ] {
            tap_center(&mut app, code, mods);
        }

        assert!(
            !app.engine.pty_input.contains_key(&slot_tab),
            "there is no PTY to type into, so nothing may be stamped"
        );
        assert!(matches!(app.prompt, PromptState::None));
    }

    /// A prompt takes every key first: with the palette open, typing lands in
    /// its filter and nothing reaches the PTY underneath.
    #[test]
    fn an_open_prompt_swallows_typing_before_the_pty() {
        let mut app = app_with_minimized_typeable_agent();
        let slot_tab = app.engine.sessions[0].slot_tab_id().to_string();
        app.prompt = PromptState::Command {
            input: TextInput::new(),
            selected: 0,
        };

        tap_center(&mut app, KeyCode::Char('x'), KeyModifiers::NONE);

        assert!(
            !app.engine.pty_input.contains_key(&slot_tab),
            "a keystroke consumed by a prompt must never reach the PTY"
        );
        match &app.prompt {
            PromptState::Command { input, .. } => {
                assert_eq!(input.text, "x", "the prompt must have received the key");
            }
            other => panic!("palette should still be open, got {other:?}"),
        }
    }

    /// Enter on a live, typeable pane types (it is sent to the agent as CR);
    /// Ctrl-g is the fullscreen key.
    #[test]
    fn enter_types_into_a_live_agent_instead_of_fullscreening() {
        let mut app = app_with_minimized_typeable_agent();
        let slot_tab = app.engine.sessions[0].slot_tab_id().to_string();

        tap_center(&mut app, KeyCode::Enter, KeyModifiers::NONE);

        assert_eq!(
            app.fullscreen_overlay,
            FullscreenOverlay::None,
            "Enter must not maximize a live agent anymore"
        );
        assert_eq!(app.input_target, InputTarget::None);
        assert!(
            app.engine.pty_input.contains_key(&slot_tab),
            "Enter must be forwarded to the agent as a keystroke"
        );
    }
    #[test]
    fn an_armed_but_unmoved_press_does_not_swallow_the_cancel_key() {
        let mut app = drag_test_app();
        app.agent_filter = Some(TextInput::with_text("s".to_string()));
        app.rebuild_left_items();
        let x = app.mouse_layout.left_list.x;

        // Pressed, never moved: this is a click in progress, not a drag, so the
        // cancel key belongs to whatever it normally closes.
        app.handle_mouse(mouse(
            MouseEventKind::Down(MouseButton::Left),
            x,
            left_row_y(&app, 0),
        ));
        assert!(app.row_drag.is_some(), "the press armed a gesture");

        app.handle_key(KeyEvent::new(KeyCode::Esc, KeyModifiers::NONE))
            .expect("key handled");

        assert!(app.row_drag.is_none(), "the keystroke still retires it");
        assert!(
            app.agent_filter.is_none(),
            "the cancel key reached its normal target",
        );
    }

    #[test]
    fn a_moved_gesture_swallows_the_cancel_key() {
        let mut app = drag_test_app();
        app.agent_filter = Some(TextInput::with_text("s".to_string()));
        app.rebuild_left_items();
        let x = app.mouse_layout.left_list.x;

        app.handle_mouse(mouse(
            MouseEventKind::Down(MouseButton::Left),
            x,
            left_row_y(&app, 0),
        ));
        app.handle_mouse(mouse(
            MouseEventKind::Drag(MouseButton::Left),
            x,
            left_row_y(&app, 1),
        ));

        app.handle_key(KeyEvent::new(KeyCode::Esc, KeyModifiers::NONE))
            .expect("key handled");

        assert!(app.row_drag.is_none(), "the drag is cancelled");
        assert!(
            app.agent_filter.is_some(),
            "cancelling a live drag does nothing else",
        );
    }

    #[test]
    fn scroll_page_up_resolves_in_interactive_scope() {
        let bindings = default_bindings();
        let key = KeyEvent::new(KeyCode::PageUp, KeyModifiers::NONE);
        assert_eq!(
            bindings.lookup(&key, BindingScope::Interactive),
            Some(Action::ScrollPageUp),
        );
    }

    #[test]
    fn scroll_page_down_resolves_in_interactive_scope() {
        let bindings = default_bindings();
        let key = KeyEvent::new(KeyCode::PageDown, KeyModifiers::NONE);
        assert_eq!(
            bindings.lookup(&key, BindingScope::Interactive),
            Some(Action::ScrollPageDown),
        );
    }

    #[test]
    fn scroll_to_top_resolves_home_in_interactive_scope() {
        let bindings = default_bindings();
        let key = KeyEvent::new(KeyCode::Home, KeyModifiers::NONE);
        assert_eq!(
            bindings.lookup(&key, BindingScope::Interactive),
            Some(Action::ScrollToTop),
        );
    }

    #[test]
    fn scroll_to_top_resolves_home_in_center_scope() {
        let bindings = default_bindings();
        let key = KeyEvent::new(KeyCode::Home, KeyModifiers::NONE);
        assert_eq!(
            bindings.lookup(&key, BindingScope::Center),
            Some(Action::ScrollToTop),
        );
    }

    #[test]
    fn scroll_to_bottom_resolves_end_in_interactive_scope() {
        let bindings = default_bindings();
        let key = KeyEvent::new(KeyCode::End, KeyModifiers::NONE);
        assert_eq!(
            bindings.lookup(&key, BindingScope::Interactive),
            Some(Action::ScrollToBottom),
        );
    }

    #[test]
    fn scroll_to_bottom_resolves_end_in_center_scope() {
        let bindings = default_bindings();
        let key = KeyEvent::new(KeyCode::End, KeyModifiers::NONE);
        assert_eq!(
            bindings.lookup(&key, BindingScope::Center),
            Some(Action::ScrollToBottom),
        );
    }

    #[test]
    fn ctrl_b_does_not_resolve_scroll_in_center_scope() {
        let bindings = default_bindings();
        let key = KeyEvent::new(KeyCode::Char('b'), KeyModifiers::CONTROL);
        assert_ne!(
            bindings.lookup(&key, BindingScope::Center),
            Some(Action::ScrollPageUp),
        );
    }

    #[test]
    fn ctrl_f_does_not_resolve_scroll_in_center_scope() {
        let bindings = default_bindings();
        let key = KeyEvent::new(KeyCode::Char('f'), KeyModifiers::CONTROL);
        assert_ne!(
            bindings.lookup(&key, BindingScope::Center),
            Some(Action::ScrollPageDown),
        );
    }

    #[test]
    fn scroll_line_up_resolves_arrow_up_in_interactive_scope() {
        let bindings = default_bindings();
        let key = KeyEvent::new(KeyCode::Up, KeyModifiers::NONE);
        assert_eq!(
            bindings.lookup(&key, BindingScope::Interactive),
            Some(Action::ScrollLineUp),
        );
    }

    #[test]
    fn scroll_line_down_resolves_arrow_down_in_interactive_scope() {
        let bindings = default_bindings();
        let key = KeyEvent::new(KeyCode::Down, KeyModifiers::NONE);
        assert_eq!(
            bindings.lookup(&key, BindingScope::Interactive),
            Some(Action::ScrollLineDown),
        );
    }

    #[test]
    fn scroll_line_up_resolves_arrow_up_in_center_scope() {
        let bindings = default_bindings();
        let key = KeyEvent::new(KeyCode::Up, KeyModifiers::NONE);
        assert_eq!(
            bindings.lookup(&key, BindingScope::Center),
            Some(Action::ScrollLineUp),
        );
    }

    #[test]
    fn scroll_line_down_resolves_arrow_down_in_center_scope() {
        let bindings = default_bindings();
        let key = KeyEvent::new(KeyCode::Down, KeyModifiers::NONE);
        assert_eq!(
            bindings.lookup(&key, BindingScope::Center),
            Some(Action::ScrollLineDown),
        );
    }

    #[test]
    fn scroll_line_down_resolves_space_in_center_scope() {
        let bindings = default_bindings();
        let key = KeyEvent::new(KeyCode::Char(' '), KeyModifiers::NONE);
        assert_eq!(
            bindings.lookup(&key, BindingScope::Center),
            Some(Action::ScrollLineDown),
        );
    }

    /// The quit confirmation counts running agents, not their tabs: one agent
    /// with three live tabs is one agent.
    #[test]
    fn the_quit_prompt_counts_one_agent_however_many_tabs_it_lives_in() {
        let mut app = test_app(default_bindings());
        let worktree = std::path::PathBuf::from(
            app.engine.sessions[0]
                .managed_worktree()
                .expect("managed test session"),
        );
        let (command, args) = ("/bin/sh", vec!["-c".to_string(), "sleep 5".to_string()]);
        let session_id = app.engine.sessions[0].id.clone();
        let slot_tab = app.engine.sessions[0].slot_tab_id().to_string();
        for tab_id in ["tab-1", "tab-2"] {
            insert_extra_tab(&mut app, &session_id, tab_id);
        }
        for tab_id in [slot_tab, "tab-1".to_string(), "tab-2".to_string()] {
            let provider = PtyClient::spawn(command, &args, &worktree, 24, 80, 1_000)
                .expect("spawn test agent");
            app.engine.providers.insert(TabId::new(tab_id), provider);
        }

        let should_quit = app
            .handle_key(KeyEvent::new(KeyCode::Char('q'), KeyModifiers::NONE))
            .expect("handle quit");

        assert!(!should_quit);
        match &app.prompt {
            PromptState::ConfirmQuit { agent_count, .. } => assert_eq!(
                *agent_count, 1,
                "three live tabs of one agent are one running agent"
            ),
            other => panic!("the quit confirmation did not open: {other:?}"),
        }
    }

    #[test]
    fn focus_skips_removed_git_pane_forward() {
        let mut app = test_app(default_bindings());
        app.panes.right_hidden = true;
        app.focus = FocusPane::Center;

        // Tab from Center should skip Files and go to Left
        app.handle_key(KeyEvent::new(KeyCode::Tab, KeyModifiers::NONE))
            .unwrap();

        assert_eq!(app.focus, FocusPane::Left);
    }

    /// An open prompt makes the pane non-typeable, so the bypass never runs and
    /// a dialog resolves Tab in its own scope whatever the option says: the
    /// delete confirmation's `ToggleSelection` still moves between Cancel and
    /// Delete over what was a typeable pane a keystroke ago.
    #[test]
    fn a_dialogs_tab_still_toggles_selection_when_the_option_is_on() {
        let mut app = app_with_minimized_typeable_agent();
        app.engine.config.ui.tab_reaches_agent = true;
        let session_id = app.engine.sessions[0].id.clone();
        let slot_tab = app.engine.sessions[0].slot_tab_id().to_string();
        app.engine.config.macros.entries.insert(
            "greet".to_string(),
            crate::config::MacroEntry {
                text: "hello".to_string(),
                surface: crate::config::MacroSurface::Agent,
            },
        );
        app.open_edit_macros();
        tap_center(&mut app, KeyCode::Char('d'), KeyModifiers::NONE);
        assert_eq!(pending_delete_state(&app), Some(("greet", false)));
        app.engine.pty_input.remove(&session_id);

        tap_center(&mut app, KeyCode::Tab, KeyModifiers::NONE);

        assert_eq!(
            pending_delete_state(&app),
            Some(("greet", true)),
            "Tab must move the dialog's focus to the confirm button"
        );
        assert!(
            !app.engine.pty_input.contains_key(&slot_tab),
            "a dialog's Tab must not also reach the agent"
        );
    }

    /// With extended keys, Ctrl-`[` is Esc wherever dux handles keys, as a
    /// classic terminal sends it: it closes a dialog the way Esc does.
    #[test]
    fn ctrl_left_bracket_closes_a_dialog_the_way_esc_does() {
        let mut app = test_app(default_bindings());
        app.set_extended_keys(crate::keybindings::ExtendedKeys::On);
        send_key_event(
            &mut app,
            KeyCode::Char('p'),
            KeyModifiers::CONTROL,
            crossterm::event::KeyEventKind::Press,
        );
        assert!(matches!(app.prompt, PromptState::Command { .. }));
        send_key_event(
            &mut app,
            KeyCode::Char('['),
            KeyModifiers::CONTROL,
            crossterm::event::KeyEventKind::Press,
        );
        assert!(matches!(app.prompt, PromptState::None));
    }
    #[test]
    fn scroll_line_down_resolves_space_in_interactive_scope() {
        let bindings = default_bindings();
        let key = KeyEvent::new(KeyCode::Char(' '), KeyModifiers::NONE);
        assert_eq!(
            bindings.lookup(&key, BindingScope::Interactive),
            Some(Action::ScrollLineDown),
        );
    }
}
