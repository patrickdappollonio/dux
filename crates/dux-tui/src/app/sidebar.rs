//! The agents list pane: selection, filtering, cursor moves and activation of
//! an agent's or a terminal's row.

use super::MouseTarget;
use super::row_card::changes_agent_row;
use super::{
    App, CenterMode, FocusPane, FullscreenOverlay, InputTarget, LaunchView, LeftItem,
    MouseClickTarget, OnDormant, SessionSurface,
};
use crate::keybindings::{Action, BindingScope};
use anyhow::Result;
use crossterm::event::{KeyCode, KeyEvent};
use dux_core::pty::ScrollDirection;

impl App {
    /// Move the agents-section selection to `index` and run every agent-row move's
    /// side effects: close the diff overlay and refresh the right pane.
    pub(crate) fn select_left_agent_item(&mut self, index: usize) {
        self.selected_left = index;
        self.close_diff_view();
        self.reload_changed_files();
        self.update_missing_project_warning();
        self.reconcile_center_target();
    }

    /// Move the Left cursor DOWN one row, wrapping to the top. Ordinary navigation
    /// and the agent-list filter share it.
    pub(crate) fn move_left_cursor_down(&mut self) {
        if let Some(next) = self.next_selectable_left_item_after(self.selected_left) {
            self.select_left_agent_item(next);
        } else if let Some(first) = self.first_selectable_left_item() {
            self.select_left_agent_item(first);
        }
    }

    /// Move the Left pane's cursor one row UP the list, wrapping to the bottom.
    pub(crate) fn move_left_cursor_up(&mut self) {
        if let Some(prev) = self.previous_selectable_left_item_before(self.selected_left) {
            self.select_left_agent_item(prev);
        } else if let Some(last) = self.last_selectable_left_item() {
            self.select_left_agent_item(last);
        }
    }

    pub(super) fn handle_left_key(&mut self, key: KeyEvent) -> Result<()> {
        if self.selected_terminal_row().is_some() {
            return {
                self.handle_left_terminal_key(key);
                Ok(())
            };
        }

        if let Some(action) = self.bindings.lookup(&key, BindingScope::Left) {
            if changes_agent_row(action) && self.refuse_row_change() {
                return Ok(());
            }
            match action {
                Action::MoveDown => self.move_left_cursor_down(),
                Action::MoveUp => self.move_left_cursor_up(),
                Action::FocusAgent => self.activate_selected_left_item(OnDormant::Launch)?,
                // From the sidebar the fullscreen toggle reopens fullscreen for a
                // live agent and never launches a dormant one; `InteractAgent` is the jump.
                Action::ToggleFullscreen => self.activate_selected_left_item(OnDormant::Leave)?,
                Action::OpenProjectBrowser => {
                    self.open_project_browser();
                }
                Action::FilterAgents => self.open_agent_filter(),
                Action::NewAgent => self.create_agent_for_selected_project(),
                Action::NewAgentFromWorktree => self.create_agent_from_existing_worktree(),
                // The same folder browser the palette command opens: one way
                // in, two gestures.
                Action::NewStandaloneAgent => self.leave_pane_for_standalone_browser(),
                Action::ForkAgent => self.fork_selected_session(),
                Action::RefreshProject => self.refresh_selected_project()?,
                Action::CheckoutProjectDefaultBranch => {
                    self.checkout_selected_project_default_branch()?;
                }
                Action::ChangeProjectBaseBranch => self.change_selected_project_base_branch()?,
                Action::ShowTerminal => self.show_or_open_first_terminal(),
                Action::DeleteSession => self.confirm_delete_selected_session(),
                Action::RenameSession => self.open_rename_session(),
                Action::OpenAgentInfo => self.open_agent_info(),
                Action::ShowHeldBackVariables => self.show_held_back_variables(),
                Action::EditMacros => self.open_edit_macros(),
                Action::CopyPath => self.copy_selected_path()?,
                Action::OpenWorktreeInEditor => self.open_selected_worktree_in_default_editor(),
                Action::ChooseWorktreeEditor => self.open_worktree_editor_picker(),
                Action::ToggleProject => self.toggle_collapse_selected_project(),
                // Under the card the same view, with nothing typed into.
                Action::InteractAgent if self.agent_row_card().is_some() => {
                    self.activate_selected_left_item(OnDormant::Leave)?;
                    self.input_target = InputTarget::None;
                    if self
                        .selected_session()
                        .is_some_and(|s| self.engine.providers.contains_key(s.slot_tab_id()))
                    {
                        self.session_surface = SessionSurface::Agent;
                        self.fullscreen_overlay = FullscreenOverlay::Agent;
                    }
                }
                Action::InteractAgent => {
                    if self.selected_session().is_some()
                        && self
                            .selected_session()
                            .is_some_and(|s| self.engine.providers.contains_key(s.slot_tab_id()))
                    {
                        self.focus = FocusPane::Center;
                        self.center_mode = CenterMode::Agent;
                        self.session_surface = SessionSurface::Agent;
                        self.input_target = InputTarget::Agent;
                        self.fullscreen_overlay = FullscreenOverlay::Agent;
                        let exit_key = self.bindings.label_for(Action::ToggleFullscreen);
                        self.set_info(format!(
                            "Fullscreen. Keys go straight to the agent. Press {exit_key} to minimize."
                        ));
                    } else {
                        let r = self.bindings.label_for(Action::ReconnectAgent);
                        let n = self.bindings.label_for(Action::NewAgent);
                        self.set_error(
                            format!("No active agent. Press \"{r}\" to restart or \"{n}\" to create a new one."),
                        );
                    }
                }
                _ => {}
            }
        }
        Ok(())
    }

    /// Route a key while the agent-list filter is active; `true` when it consumed
    /// the key. Typing edits the query, Up/Down move over the filtered rows, and
    /// Enter activates the row and leaves the filter with it still selected.
    pub(super) fn handle_agent_filter_key(&mut self, key: KeyEvent) -> Result<bool> {
        if self.agent_filter.is_none() {
            return Ok(false);
        }
        match key.code {
            KeyCode::Enter if self.selected_terminal_row().is_some() => {
                // Resolve the terminal by id before the filter closes: the restored
                // full list is longer, so the cursor's index names a different row.
                let keep = self.selected_terminal_row();
                self.open_selected_terminal_row();
                self.close_agent_filter();
                if let Some(id) = keep {
                    self.reselect_left_terminal(&id);
                }
                Ok(true)
            }
            KeyCode::Enter => {
                // Preserve the activated agent across the exit so the restored full
                // list keeps it selected (Enter on the Inactive toggle has no agent).
                let keep = self.selected_session().map(|s| s.id.clone());
                self.activate_selected_left_item(OnDormant::Launch)?;
                self.close_agent_filter();
                if let Some(id) = keep {
                    self.reselect_left_session(&id);
                }
                Ok(true)
            }
            KeyCode::Down => {
                self.move_left_cursor_down();
                Ok(true)
            }
            KeyCode::Up => {
                self.move_left_cursor_up();
                Ok(true)
            }
            _ => {
                // Delegate editing keys to the text input; a consumed key re-filters
                // live, and what it rejects (Tab, modifier chords) falls through.
                if let Some(input) = self.agent_filter.as_mut()
                    && input.handle_key(key)
                {
                    self.rebuild_left_items_for_filter();
                    return Ok(true);
                }
                Ok(false)
            }
        }
    }

    /// After leaving filter mode, move the Left selection back onto the row for
    /// `session_id` in the restored full list, if it is still present.
    pub(crate) fn reselect_left_session(&mut self, session_id: &str) {
        if let Some(index) = self.left_items().iter().position(|item| {
            matches!(item, LeftItem::Session(i)
                if self.engine.sessions.get(*i).is_some_and(|s| s.id == session_id))
        }) {
            self.selected_left = index;
        }
    }

    /// After leaving filter mode, reselect `terminal_id`'s row in the restored
    /// list; the twin of [`Self::reselect_left_session`].
    pub(crate) fn reselect_left_terminal(&mut self, terminal_id: &str) {
        // The list names a terminal row by its first tab.
        let first = self
            .terminal_row_tabs(terminal_id)
            .into_iter()
            .next()
            .unwrap_or_else(|| terminal_id.to_string());
        if let Some(index) = self.left_items().iter().position(|item| {
            matches!(item, LeftItem::Terminal(i)
                if self.left_terminals.get(*i).is_some_and(|id| *id == first))
        }) {
            self.selected_left = index;
            self.reconcile_center_target();
        }
    }

    /// Open the standalone folder browser from the Left pane, closing the agent
    /// filter first so a pruned list never waits under a forgotten query.
    fn leave_pane_for_standalone_browser(&mut self) {
        if self.agent_filter.is_some() {
            self.close_agent_filter();
        }
        {
            self.open_new_standalone_agent();
        }
    }

    /// Keys on a project or standalone terminal's row of the list.
    fn handle_left_terminal_key(&mut self, key: KeyEvent) {
        if let Some(action) = self.bindings.lookup(&key, BindingScope::Left) {
            match action {
                Action::MoveDown => self.move_left_cursor_down(),
                Action::MoveUp => self.move_left_cursor_up(),
                Action::FocusAgent => self.open_selected_terminal_row(),
                Action::ToggleFullscreen => {
                    self.open_selected_terminal_row();
                    self.fullscreen_overlay = FullscreenOverlay::Terminal;
                }
                Action::ShowTerminal => {
                    self.spawn_terminal_for_selected_terminal();
                }
                // The row's delete closes the whole row, as an agent row's
                // deletes the whole agent.
                Action::DeleteSession => self.confirm_close_terminal_row(),
                Action::FilterAgents => self.open_agent_filter(),
                // A standalone agent belongs to no row, so it is creatable anywhere in
                // the Left pane, and the footer names the key on a terminal row too.
                Action::NewStandaloneAgent => self.leave_pane_for_standalone_browser(),
                _ => {}
            }
        }
    }

    pub(super) fn set_left_selection(&mut self, index: usize) {
        if !self.is_selectable_left_item(index) {
            return;
        }
        self.focus = FocusPane::Left;
        self.input_target = InputTarget::None;
        self.fullscreen_overlay = FullscreenOverlay::None;
        if self.selected_left != index {
            self.selected_left = index;
            self.close_diff_view();
            self.reload_changed_files();
        }
    }

    /// Activate the selected Projects-pane item; `on_dormant` tells an explicit
    /// activate, which launches, from the fullscreen toggle, which never does.
    fn activate_selected_left_item(&mut self, on_dormant: OnDormant) -> Result<()> {
        let item = self.left_items().get(self.selected_left).copied();
        match item {
            Some(LeftItem::Terminal(_)) => {
                self.open_selected_terminal_row();
                if on_dormant == OnDormant::Leave {
                    self.fullscreen_overlay = FullscreenOverlay::Terminal;
                }
            }
            // Looking at a row this surface does not drive: its card, where it
            // is taken over, in place of whatever the center pane showed.
            Some(LeftItem::Session(_)) if self.agent_row_card().is_some() => {
                self.close_diff_view();
                self.center_mode = CenterMode::Agent;
                self.focus = FocusPane::Center;
                self.reload_changed_files();
            }
            Some(LeftItem::Session(_)) => {
                self.center_mode = CenterMode::Agent;
                self.focus = FocusPane::Center;
                // Activating the row is about the agent, so the agent part takes
                // the keyboard (the layout hands it back when not drawn).
                self.session_surface = SessionSurface::Agent;
                self.reload_changed_files();
                if self
                    .selected_session()
                    .is_some_and(|s| self.engine.providers.contains_key(s.slot_tab_id()))
                {
                    if on_dormant == OnDormant::Launch {
                        // Enter and the sidebar double-click land on the windowed
                        // typeable pane, leaving fullscreen and the raw-input target off.
                        self.reset_pty_scrollback();
                        self.input_target = InputTarget::None;
                        self.fullscreen_overlay = FullscreenOverlay::None;
                    } else {
                        self.input_target = InputTarget::Agent;
                        self.fullscreen_overlay = FullscreenOverlay::Agent;
                    }
                } else if self.selected_session().is_some() {
                    if on_dormant == OnDormant::Launch {
                        // Enter from the sidebar focuses the minimized typeable
                        // center, so a dormant launch is minimized-seeking.
                        self.reconnect_selected_session(LaunchView::Minimized)?;
                    } else {
                        self.exit_interactive_without_launch();
                    }
                }
            }
            // Enter/activate on the Inactive tail toggles it open/closed.
            Some(LeftItem::InactiveToggle) => self.toggle_collapse_selected_project(),
            None => {}
        }
        Ok(())
    }

    fn activate_selected_left_item_from_mouse(&mut self) {
        if let Err(err) = self.activate_selected_left_item(OnDormant::Launch) {
            self.set_error(format!("Mouse activation failed: {err}"));
        }
    }

    /// Move the list's rows one item per wheel step, stopping at either end;
    /// the cursor, the focus and the agent pane stay as they are.
    pub(super) fn scroll_left_list(&mut self, direction: ScrollDirection) {
        let top = self.left_list.top;
        self.left_list.top = match direction {
            ScrollDirection::Up => top.saturating_sub(1),
            ScrollDirection::Down => top.saturating_add(1).min(self.left_list.last_top),
        };
        self.left_list.wheel_left_cursor_at = Some(self.selected_left);
        self.mark_frame_dirty();
    }

    pub(super) fn handle_left_pointer_target(&mut self, target: MouseTarget) -> bool {
        match target {
            MouseTarget::LeftPane => {
                self.focus = FocusPane::Left;
                self.input_target = InputTarget::None;
                self.fullscreen_overlay = FullscreenOverlay::None;
            }
            MouseTarget::LeftRow(index) => {
                let double_click =
                    self.register_mouse_click(MouseClickTarget::LeftPane, Some(index));
                self.set_left_selection(index);
                if double_click {
                    self.activate_selected_left_item_from_mouse();
                } else {
                    // A single press on a reorderable row arms a drag; the second
                    // press of a double click never does, since it already activated the row.
                    self.arm_row_drag(index);
                }
            }
            _ => return false,
        }
        true
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::app::test_support::*;
    use crate::app::{LeftRow, PromptState, TextInput};
    use crate::model::{AgentSession, ProviderKind, SessionStatus, SessionSurface};
    use crate::numeric::usize_to_u16_wrapping;
    use crate::pty::PtyClient;
    use chrono::Utc;
    use crossterm::event::{KeyCode, KeyEvent, KeyModifiers, MouseButton, MouseEventKind};
    use dux_core::ids::TabId;
    use ratatui::backend::TestBackend;

    #[test]
    fn slash_opens_filter_mode_and_typing_narrows_the_agent_list() {
        let mut app = test_app(default_bindings());
        let now = Utc::now();
        let project_id = app.engine.projects[0].id.clone();
        app.engine.sessions.clear();
        for branch in ["api", "web", "auth"] {
            app.engine.sessions.push(filter_test_session(
                &format!("session-{branch}"),
                branch,
                &project_id,
                now,
            ));
        }
        app.rebuild_left_items();
        app.focus = FocusPane::Left;

        // `/` (the Left-scope FilterAgents binding) enters filter mode.
        app.handle_key(KeyEvent::new(KeyCode::Char('/'), KeyModifiers::NONE))
            .unwrap();
        assert!(app.agent_filter.is_some(), "slash should open filter mode");

        // Typing routes into the query (letters are input, not hotkeys) and
        // live-filters: "au" matches only the "auth" branch.
        for c in ['a', 'u'] {
            app.handle_key(KeyEvent::new(KeyCode::Char(c), KeyModifiers::NONE))
                .unwrap();
        }
        assert_eq!(app.agent_filter.as_ref().unwrap().text, "au");
        assert_eq!(filtered_branches(&app), vec!["auth".to_string()]);

        // Backspacing to an empty query restores the full list.
        app.handle_key(KeyEvent::new(KeyCode::Backspace, KeyModifiers::NONE))
            .unwrap();
        app.handle_key(KeyEvent::new(KeyCode::Backspace, KeyModifiers::NONE))
            .unwrap();
        assert_eq!(app.agent_filter.as_ref().unwrap().text, "");
        assert_eq!(filtered_branches(&app).len(), 3);
    }

    #[test]
    fn filter_matches_project_name_across_projects() {
        let mut app = test_app(default_bindings());
        let now = Utc::now();
        let demo_id = app.engine.projects[0].id.clone();
        // A second project whose name (not branch) is the discriminating field.
        let mut website = app.engine.projects[0].clone();
        website.id = "project-website".to_string();
        website.name = "website".to_string();
        app.engine.projects.push(website);

        app.engine.sessions.clear();
        // Identical branch/title, so only the project name differs.
        app.engine
            .sessions
            .push(filter_test_session("s-demo", "feature", &demo_id, now));
        app.engine.sessions.push(filter_test_session(
            "s-web",
            "feature",
            "project-website",
            now,
        ));
        app.rebuild_left_items();

        app.open_agent_filter();
        for c in "site".chars() {
            app.agent_filter.as_mut().unwrap().insert_char(c);
        }
        app.rebuild_left_items();

        let ids: Vec<String> = app
            .left_items()
            .iter()
            .filter_map(|item| match item {
                LeftItem::Session(i) => Some(app.engine.sessions[*i].id.clone()),
                LeftItem::Terminal(_) | LeftItem::InactiveToggle => None,
            })
            .collect();
        assert_eq!(ids, vec!["s-web".to_string()]);
    }

    /// A filter query that matches ZERO sessions must not panic when the user
    /// navigates or presses Enter, and must leave a valid selection.
    #[test]
    fn agent_filter_zero_matches_navigation_and_enter_do_not_panic() {
        let mut app = test_app(default_bindings());
        let now = Utc::now();
        let project_id = app.engine.projects[0].id.clone();
        app.engine.sessions.clear();
        for branch in ["api", "web"] {
            app.engine.sessions.push(filter_test_session(
                &format!("session-{branch}"),
                branch,
                &project_id,
                now,
            ));
        }
        app.rebuild_left_items();
        app.focus = FocusPane::Left;

        app.open_agent_filter();
        for c in "zzzznomatch".chars() {
            app.handle_key(KeyEvent::new(KeyCode::Char(c), KeyModifiers::NONE))
                .unwrap();
        }
        assert!(
            filtered_branches(&app).is_empty(),
            "the query should match nothing",
        );

        app.handle_key(KeyEvent::new(KeyCode::Down, KeyModifiers::NONE))
            .unwrap();
        app.handle_key(KeyEvent::new(KeyCode::Up, KeyModifiers::NONE))
            .unwrap();
        app.handle_key(KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE))
            .unwrap();

        let len = app.left_items().len();
        assert!(
            len == 0 || app.selected_left < len,
            "selection {} must be valid for a list of {len}",
            app.selected_left,
        );
    }

    #[test]
    fn esc_exits_filter_mode_and_restores_full_list() {
        let mut app = test_app(default_bindings());
        let now = Utc::now();
        let project_id = app.engine.projects[0].id.clone();
        app.engine.sessions.clear();
        for branch in ["api", "web"] {
            app.engine.sessions.push(filter_test_session(
                &format!("session-{branch}"),
                branch,
                &project_id,
                now,
            ));
        }
        app.rebuild_left_items();
        app.focus = FocusPane::Left;

        app.open_agent_filter();
        for c in "api".chars() {
            app.handle_key(KeyEvent::new(KeyCode::Char(c), KeyModifiers::NONE))
                .unwrap();
        }
        assert_eq!(filtered_branches(&app), vec!["api".to_string()]);

        // Esc routes through the shared overlay-dismiss path (close_top_overlay).
        app.handle_key(KeyEvent::new(KeyCode::Esc, KeyModifiers::NONE))
            .unwrap();
        assert!(app.agent_filter.is_none(), "Esc should exit filter mode");
        assert_eq!(filtered_branches(&app).len(), 2);
    }

    #[test]
    fn enter_activates_filtered_row_and_exits_filter_mode() {
        let mut app = test_app(default_bindings());
        let now = Utc::now();
        let project_id = app.engine.projects[0].id.clone();
        app.engine.sessions.clear();
        for branch in ["api", "web"] {
            app.engine.sessions.push(filter_test_session(
                &format!("session-{branch}"),
                branch,
                &project_id,
                now,
            ));
        }
        app.rebuild_left_items();
        app.focus = FocusPane::Left;

        app.open_agent_filter();
        for c in "web".chars() {
            app.handle_key(KeyEvent::new(KeyCode::Char(c), KeyModifiers::NONE))
                .unwrap();
        }
        assert_eq!(filtered_branches(&app), vec!["web".to_string()]);

        app.handle_key(KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE))
            .unwrap();
        assert!(app.agent_filter.is_none(), "Enter should exit filter mode");
        assert_eq!(filtered_branches(&app).len(), 2);
        assert_eq!(
            app.selected_session().map(|s| s.id.clone()),
            Some("session-web".to_string()),
            "the activated agent stays selected after the filter closes"
        );
    }

    #[test]
    fn manual_mode_displays_sessions_in_verbatim_order() {
        // A web-set "manual" renders engine.sessions in verbatim order; the TUI
        // displays but never offers manual.
        let mut app = test_app(default_bindings());
        let now = Utc::now();
        let project_id = app.engine.projects[0].id.clone();
        let project_path = app.engine.projects[0].path.clone();

        app.engine.sessions.clear();
        for name in ["charlie", "alpha", "bravo"] {
            let session = AgentSession {
                id: format!("session-{name}"),
                slot_tab_id: format!("session-{name}-slot"),
                provider: ProviderKind::from_str("codex"),
                title: None,
                started_providers: Vec::new(),
                desired_running: false,
                auto_reopen_enabled: true,
                status: SessionStatus::Active,
                created_at: now,
                updated_at: now,
                last_focused_tab: None,
                workspace: dux_core::model::AgentWorkspace::Managed(
                    dux_core::model::ManagedWorkspace {
                        project_id: project_id.clone(),
                        project_path: Some(project_path.clone()),
                        source_branch: "main".to_string(),
                        branch_name: name.to_string(),
                        initial_branch: name.to_string(),
                        branch_provenance: dux_core::model::BranchProvenance::CreatedByDux,
                        worktree_path: app
                            .engine
                            .paths
                            .worktrees_root
                            .join(name)
                            .display()
                            .to_string(),
                    },
                ),
            };
            app.engine.sessions.push(session);
        }

        app.engine.config.ui.agent_sort = "manual".to_string();
        app.rebuild_left_items();

        let displayed: Vec<String> = app
            .left_items()
            .iter()
            .filter_map(|item| match item {
                LeftItem::Session(i) => Some(
                    app.engine.sessions[*i]
                        .branch_name()
                        .expect("managed test session")
                        .to_string(),
                ),
                LeftItem::Terminal(_) | LeftItem::InactiveToggle => None,
            })
            .collect();
        assert_eq!(displayed, vec!["charlie", "alpha", "bravo"]);
    }

    #[test]
    fn mouse_click_left_row_focuses_and_selects_it() {
        let mut app = test_app(default_bindings());
        install_mouse_layout(&mut app);
        app.focus = FocusPane::Center;

        app.handle_mouse(mouse(MouseEventKind::Down(MouseButton::Left), 2, 1));

        assert_eq!(app.focus, FocusPane::Left);
        assert_eq!(app.selected_left, 0);
    }

    #[test]
    fn mouse_click_left_pane_chrome_focuses_left_pane() {
        let mut app = test_app(default_bindings());
        install_mouse_layout(&mut app);
        app.focus = FocusPane::Files;

        app.handle_mouse(mouse(MouseEventKind::Down(MouseButton::Left), 0, 0));

        assert_eq!(app.focus, FocusPane::Left);
    }

    #[test]
    fn mouse_click_empty_left_list_focuses_left_pane() {
        let mut app = test_app(default_bindings());
        install_mouse_layout(&mut app);
        app.engine.projects.clear();
        app.engine.sessions.clear();
        app.left_items_cache.clear();
        app.selected_left = 0;
        app.focus = FocusPane::Center;

        app.handle_mouse(mouse(MouseEventKind::Down(MouseButton::Left), 2, 1));

        assert_eq!(app.focus, FocusPane::Left);
    }

    #[test]
    fn mouse_click_on_a_terminal_row_selects_it_and_shows_it() {
        let mut app = test_app(default_bindings());
        add_terminal(
            &mut app,
            "term-1",
            dux_core::model::TerminalOwner::Standalone,
        );
        app.focus = FocusPane::Center;
        install_mouse_layout(&mut app);
        let row = app
            .left_rows
            .iter()
            .position(|row| *row == LeftRow::Terminal("term-1".to_string()))
            .expect("a standalone terminal is a row");

        app.handle_mouse(mouse(
            MouseEventKind::Down(MouseButton::Left),
            app.mouse_layout.left_list.x + 1,
            app.mouse_layout.left_list.y + usize_to_u16_wrapping(row),
        ));
        // The center pane follows the selection on the next frame.
        ratatui::Terminal::new(TestBackend::new(100, 30))
            .expect("terminal")
            .draw(|frame| app.render(frame))
            .expect("render");

        assert_eq!(app.focus, FocusPane::Left);
        assert_eq!(app.selected_terminal_row().as_deref(), Some("term-1"));
        assert_eq!(app.session_surface, SessionSurface::Terminal);
        assert_eq!(app.active_terminal_id.as_deref(), Some("term-1"));
        assert_eq!(
            app.input_target,
            InputTarget::None,
            "a single click selects; it does not start typing into the terminal"
        );
    }

    #[test]
    fn mouse_double_click_session_row_activates_like_enter() {
        let mut app = test_app(default_bindings());
        install_mouse_layout(&mut app);
        app.selected_left = 1;
        app.focus = FocusPane::Left;

        app.handle_mouse(mouse(MouseEventKind::Down(MouseButton::Left), 2, 2));
        app.handle_mouse(mouse(MouseEventKind::Down(MouseButton::Left), 2, 2));

        assert_eq!(app.focus, FocusPane::Center);
        assert!(matches!(app.center_mode, CenterMode::Agent));
        assert_eq!(app.selected_left, 1);
    }

    #[test]
    fn inactive_section_auto_expands_when_all_agents_are_inactive() {
        use crate::model::SessionStatus;
        let mut app = test_app(default_bindings());
        // The fixture seeds a single Detached agent and no active ones.
        app.rebuild_left_items();
        assert!(
            !app.inactive_tail.collapsed,
            "a wholly-inactive workspace expands the Inactive section by default",
        );

        // Add an active agent: the section auto-collapses again.
        let mut active = app.engine.sessions[0].clone();
        active.id = "active-1".to_string();
        active.status = SessionStatus::Active;
        app.engine.sessions.push(active);
        app.rebuild_left_items();
        assert!(
            app.inactive_tail.collapsed,
            "an active agent collapses the Inactive tail",
        );

        // A manual toggle takes over and sticks across rebuilds.
        app.toggle_collapse_selected_project();
        assert!(app.inactive_tail.overridden);
        let after = app.inactive_tail.collapsed;
        app.rebuild_left_items();
        assert_eq!(
            app.inactive_tail.collapsed, after,
            "a manual toggle overrides the auto-manage",
        );
    }

    #[test]
    fn first_inactive_agent_gets_tinted_frame() {
        use crate::model::SessionStatus;
        use ratatui::Terminal;
        use ratatui::backend::TestBackend;

        let mut app = test_app(default_bindings());
        let mut inactive = app.engine.sessions[0].clone();
        inactive.id = "inactive-1".to_string();
        app.engine.sessions.push(inactive);
        let active_id = app.engine.sessions[0].id.clone();
        app.engine
            .mark_session_status(&active_id, SessionStatus::Active);
        app.engine
            .mark_session_status("inactive-1", SessionStatus::Exited);
        app.focus = FocusPane::Left;
        // Expand the Inactive section by hand so the inactive agent renders.
        app.inactive_tail.collapsed = false;
        app.inactive_tail.overridden = true;
        app.rebuild_left_items();
        // Select the inactive agent (the Session that sorts after the toggle).
        let sel = app
            .left_items()
            .iter()
            .enumerate()
            .filter(|(_, i)| matches!(i, LeftItem::Session(_)))
            .map(|(idx, _)| idx)
            .next_back()
            .expect("inactive agent row");
        app.selected_left = sel;

        let backend = TestBackend::new(120, 30);
        let mut terminal = Terminal::new(backend).expect("terminal");
        terminal
            .draw(|frame| app.render(frame))
            .expect("render frame");

        let rel_start = app
            .mouse_layout
            .left_row_to_item
            .iter()
            .position(|&i| i == sel)
            .expect("inactive agent visible");
        assert!(rel_start > 0, "inactive agent is not the first row");
        // The selected inactive agent gets the tinted selection band on its name
        // row like any other agent, with no accent bar.
        let y = app.mouse_layout.left_list.y + usize_to_u16_wrapping(rel_start);
        let buf = terminal.backend().buffer();
        let gx = app.mouse_layout.left_list.x;
        assert_ne!(
            buf[(gx, y)].symbol(),
            "▌",
            "no accent bar on the inactive agent"
        );
        assert_eq!(
            buf[(gx, y)].bg,
            app.theme.selection_bar_tint(),
            "the first inactive agent's name row is tinted",
        );
    }

    #[test]
    fn left_nav_wraps_from_last_agent_to_first() {
        let mut app = two_active_agents_app();
        let first = app.first_selectable_left_item().expect("an agent row");
        let last = app.last_selectable_left_item().expect("an agent row");
        assert_ne!(
            first, last,
            "need at least two selectable rows to test wrap"
        );
        app.selected_left = last;
        // Down past the last agent (no terminals below) wraps to the top.
        app.handle_key(KeyEvent::new(KeyCode::Down, KeyModifiers::NONE))
            .unwrap();
        assert_eq!(app.selected_left, first);
    }

    #[test]
    fn left_nav_wraps_from_first_agent_to_last() {
        let mut app = two_active_agents_app();
        let first = app.first_selectable_left_item().expect("an agent row");
        let last = app.last_selectable_left_item().expect("an agent row");
        app.selected_left = first;
        // Up from the first agent (no terminals) wraps to the last agent.
        app.handle_key(KeyEvent::new(KeyCode::Up, KeyModifiers::NONE))
            .unwrap();
        assert_eq!(app.selected_left, last);
    }

    #[test]
    fn mouse_double_click_left_pane_empty_space_does_not_activate_selected_row() {
        let mut app = test_app(default_bindings());
        install_mouse_layout(&mut app);
        app.selected_left = 1;
        app.focus = FocusPane::Center;

        app.handle_mouse(mouse(MouseEventKind::Down(MouseButton::Left), 2, 9));
        app.handle_mouse(mouse(MouseEventKind::Down(MouseButton::Left), 2, 9));

        assert_eq!(app.focus, FocusPane::Left);
        assert_eq!(app.fullscreen_overlay, FullscreenOverlay::None);
        assert_eq!(app.input_target, InputTarget::None);
        assert!(matches!(app.center_mode, CenterMode::Agent));
        assert_eq!(app.selected_left, 1);
    }

    /// Twenty agents in a list too short to show them all, drawn once, with
    /// the first agent selected and the agent pane focused.
    fn long_list_app() -> (App, ratatui::Terminal<TestBackend>) {
        let mut app = test_app(default_bindings());
        let now = Utc::now();
        let project_id = app.engine.projects[0].id.clone();
        app.engine.sessions.clear();
        for n in 0..20 {
            let id = format!("agent-{n:02}");
            app.engine
                .sessions
                .push(filter_test_session(&id, &id, &project_id, now));
        }
        app.rebuild_left_items();
        app.selected_left = 0;
        app.focus = FocusPane::Center;
        let mut terminal = test_terminal();
        draw_frame(&mut app, &mut terminal);
        (app, terminal)
    }

    /// The items the last frame drew, first and last.
    fn drawn_items(app: &App) -> (usize, usize) {
        let map = &app.mouse_layout.left_row_to_item;
        (
            *map.first().expect("a drawn row"),
            *map.last().expect("a drawn row"),
        )
    }

    fn wheel_over_the_list(
        app: &mut App,
        terminal: &mut ratatui::Terminal<TestBackend>,
        kind: MouseEventKind,
        steps: usize,
    ) {
        let list = app.mouse_layout.left_list;
        for _ in 0..steps {
            app.handle_mouse(mouse(kind, list.x + 2, list.y + 1));
            draw_frame(app, terminal);
        }
    }

    #[test]
    fn each_wheel_step_over_the_list_moves_its_rows_by_one_and_selects_nothing() {
        let (mut app, mut terminal) = long_list_app();
        let selected = app.selected_session().map(|s| s.id.clone());
        assert_eq!(
            drawn_items(&app).0,
            0,
            "test setup: the list starts at its top"
        );

        wheel_over_the_list(&mut app, &mut terminal, MouseEventKind::ScrollDown, 4);

        assert_eq!(drawn_items(&app).0, 4, "four steps move the rows by four");
        assert_eq!(app.selected_left, 0, "the wheel selects no agent");
        assert_eq!(app.selected_session().map(|s| s.id.clone()), selected);
        assert_eq!(app.focus, FocusPane::Center, "the wheel moves no focus");

        wheel_over_the_list(&mut app, &mut terminal, MouseEventKind::ScrollUp, 3);
        assert_eq!(
            drawn_items(&app).0,
            1,
            "three steps back move them back by three"
        );
    }

    #[test]
    fn the_wheel_stops_the_list_at_both_ends() {
        let (mut app, mut terminal) = long_list_app();

        wheel_over_the_list(&mut app, &mut terminal, MouseEventKind::ScrollDown, 60);
        let (first, last) = drawn_items(&app);
        assert_eq!(last, 19, "the last agent is drawn");
        let at_bottom = first;
        wheel_over_the_list(&mut app, &mut terminal, MouseEventKind::ScrollDown, 1);
        assert_eq!(
            drawn_items(&app).0,
            at_bottom,
            "past the last agent the list does not move"
        );

        wheel_over_the_list(&mut app, &mut terminal, MouseEventKind::ScrollUp, 60);
        assert_eq!(drawn_items(&app).0, 0, "the list stops at its first agent");
    }

    /// The selected agent stays selected out of view; moving the cursor
    /// brings it back into the list from where the wheel left it.
    #[test]
    fn moving_the_cursor_after_a_wheel_brings_the_selected_agent_into_view() {
        let (mut app, mut terminal) = long_list_app();
        wheel_over_the_list(&mut app, &mut terminal, MouseEventKind::ScrollDown, 8);
        assert!(
            !app.mouse_layout.left_row_to_item.contains(&0),
            "test setup: the selected agent scrolled out of view"
        );

        app.focus = FocusPane::Left;
        app.handle_key(KeyEvent::new(KeyCode::Down, KeyModifiers::NONE))
            .unwrap();
        draw_frame(&mut app, &mut terminal);

        assert_eq!(app.selected_left, 1);
        assert!(
            app.mouse_layout.left_row_to_item.contains(&1),
            "the moved cursor is drawn"
        );
    }

    /// A click on a row the wheel brought into view selects it where it is.
    #[test]
    fn a_click_after_a_wheel_selects_the_row_under_the_pointer_without_moving_the_list() {
        let (mut app, mut terminal) = long_list_app();
        wheel_over_the_list(&mut app, &mut terminal, MouseEventKind::ScrollDown, 8);
        let before = drawn_items(&app);
        let list = app.mouse_layout.left_list;
        let row = list.y + 4;
        let item = app.mouse_layout.left_row_to_item[usize::from(row - list.y)];

        app.handle_mouse(mouse(
            MouseEventKind::Down(MouseButton::Left),
            list.x + 2,
            row,
        ));
        app.handle_mouse(mouse(
            MouseEventKind::Up(MouseButton::Left),
            list.x + 2,
            row,
        ));
        draw_frame(&mut app, &mut terminal);

        assert_eq!(app.selected_left, item);
        assert_eq!(drawn_items(&app), before, "the list stays where it was");
    }

    /// Walking down a long list leaves the cursor on the last whole row, with
    /// part of the next agent's rows left blank below it when the list's height
    /// is not a multiple of a row's. One wheel step up from there still moves
    /// the rows, and the selected agent, now cut off at the bottom and not drawn,
    /// leaves no tint behind.
    #[test]
    fn a_wheel_step_up_moves_the_rows_with_the_cursor_on_the_last_whole_row() {
        let (mut app, _) = long_list_app();
        let mut terminal = ratatui::Terminal::new(TestBackend::new(100, 31)).expect("terminal");
        draw_frame(&mut app, &mut terminal);
        app.focus = FocusPane::Left;
        while drawn_items(&app).0 == 0 {
            app.handle_key(KeyEvent::new(KeyCode::Down, KeyModifiers::NONE))
                .unwrap();
            draw_frame(&mut app, &mut terminal);
        }
        let map = app.mouse_layout.left_row_to_item.clone();
        let rows_of = |item: usize| map.iter().filter(|&&i| i == item).count();
        let row_height = rows_of(app.selected_left);
        assert_ne!(
            map.len() % row_height,
            0,
            "test setup: the list's height is not a multiple of a row's, rows {map:?}"
        );
        let top = drawn_items(&app).0;
        app.focus = FocusPane::Center;

        wheel_over_the_list(&mut app, &mut terminal, MouseEventKind::ScrollUp, 1);

        assert_eq!(
            drawn_items(&app).0,
            top - 1,
            "one step moves the rows by one"
        );
        let list = app.mouse_layout.left_list;
        let tint = app.theme.selection_bar_tint();
        let buf = terminal.backend().buffer();
        for y in list.y.saturating_sub(1)..list.y + list.height {
            for x in list.x..list.x + list.width {
                let cell = &buf[(x, y)];
                assert!(
                    cell.bg != tint && !(cell.fg == tint && ["▄", "▀"].contains(&cell.symbol())),
                    "the undrawn selected agent tints nothing, but ({x}, {y}) is tinted"
                );
            }
        }
    }

    #[test]
    fn only_project_and_standalone_terminals_are_rows_of_the_list() {
        let mut app = test_app(default_bindings());
        add_terminal(
            &mut app,
            "term-agent",
            dux_core::model::TerminalOwner::Session("session-1".to_string()),
        );
        add_terminal(
            &mut app,
            "term-project",
            dux_core::model::TerminalOwner::Project("project-1".to_string()),
        );
        add_terminal(
            &mut app,
            "term-standalone",
            dux_core::model::TerminalOwner::Standalone,
        );

        let mut rows: Vec<&str> = app
            .left_rows
            .iter()
            .filter_map(|row| match row {
                LeftRow::Terminal(id) => Some(id.as_str()),
                LeftRow::Agent(_) | LeftRow::InactiveToggle => None,
            })
            .collect();
        rows.sort_unstable();
        assert_eq!(
            rows,
            vec!["term-project", "term-standalone"],
            "an agent's own terminal lives in its dock, not in the list"
        );
    }

    #[test]
    fn j_and_k_walk_terminal_and_agent_rows_as_one_list() {
        let mut app = two_active_agents_app();
        add_terminal(
            &mut app,
            "term-1",
            dux_core::model::TerminalOwner::Standalone,
        );
        let terminal = app
            .left_rows
            .iter()
            .position(|row| *row == LeftRow::Terminal("term-1".to_string()))
            .expect("the terminal is a row");
        let last = app.last_selectable_left_item().expect("a row");
        assert_ne!(terminal, last, "the agents follow the terminal");
        app.selected_left = terminal;

        app.handle_key(KeyEvent::new(KeyCode::Char('j'), KeyModifiers::NONE))
            .unwrap();
        assert_eq!(app.selected_left, terminal + 1, "j steps onto the next row");
        assert!(app.selected_session().is_some(), "the next row is an agent");

        app.handle_key(KeyEvent::new(KeyCode::Char('k'), KeyModifiers::NONE))
            .unwrap();
        assert_eq!(app.selected_terminal_row().as_deref(), Some("term-1"));
    }

    /// A just-launched standalone terminal is the selected row, scrolled into
    /// view, rather than whichever row the cursor held before, which can sit a
    /// screenful away from the new one.
    #[test]
    fn a_new_terminal_is_the_selected_and_visible_row() {
        use ratatui::Terminal;
        use ratatui::backend::TestBackend;

        let mut app = test_app(default_bindings());
        app.engine.config.terminal.command = "cat".to_string();
        app.engine.config.terminal.args = vec![];
        app.engine.config.ui.agent_sort = "manual".to_string();
        let mut first = None;
        for _ in 0..8 {
            let (id, _) = app
                .engine
                .create_standalone_terminal(24, 80)
                .expect("standalone terminal");
            first.get_or_insert(id);
        }
        app.rebuild_left_items();
        app.reselect_left_terminal(&first.expect("a terminal"));

        app.execute_command("new-standalone-terminal")
            .expect("should spawn a standalone terminal");
        let new_id = app.active_terminal_id.clone().expect("a new terminal");

        assert_eq!(
            app.selected_terminal_row().as_deref(),
            Some(new_id.as_str()),
            "the cursor must be on the terminal that was just launched"
        );
        let mut terminal = Terminal::new(TestBackend::new(120, 30)).expect("terminal");
        terminal
            .draw(|frame| app.render(frame))
            .expect("render frame");
        assert!(
            app.mouse_layout
                .left_row_to_item
                .contains(&app.selected_left),
            "the new terminal's row must be on screen; visible items {:?}, selected {}",
            app.mouse_layout.left_row_to_item,
            app.selected_left
        );
    }

    /// Under the `active` sort a terminal being typed into floats to the top
    /// after its launch, so the cursor is resolved by id when the list is
    /// rebuilt, never by the launch-time index.
    #[test]
    fn new_terminal_cursor_survives_active_sort_reorder() {
        let mut app = test_app(default_bindings());
        app.engine.config.terminal.command = "cat".to_string();
        app.engine.config.terminal.args = vec![];
        app.engine.config.ui.agent_sort = "active".to_string();
        for _ in 0..8 {
            app.engine.create_standalone_terminal(24, 80).unwrap();
        }
        app.execute_command("new-standalone-terminal").unwrap();
        let new_id = app.active_terminal_id.clone().unwrap();
        let launched_at = app.selected_left;
        app.engine
            .pty_input
            .insert(new_id.clone(), std::time::Instant::now());

        app.rebuild_left_items();

        assert_ne!(app.selected_left, launched_at, "the typed-into row moved");
        assert_eq!(
            app.selected_terminal_row().as_deref(),
            Some(new_id.as_str())
        );
    }

    /// A query that hides the selected row has to move the cursor onto a row
    /// that still exists; without the repair the selection would point at a
    /// hidden row and act on the wrong terminal.
    #[test]
    fn filtering_away_the_selected_terminal_repairs_the_cursor() {
        let mut app = test_app(default_bindings());
        app.engine.config.terminal.command = "cat".to_string();
        app.engine.config.terminal.args = vec![];
        let (project_tid, _) = app
            .engine
            .create_project_terminal("project-1", 24, 80)
            .expect("project terminal");
        let (standalone_tid, _) = app
            .engine
            .create_standalone_terminal(24, 80)
            .expect("standalone terminal");
        app.engine.config.ui.agent_sort = "manual".to_string();
        app.focus = FocusPane::Left;
        app.rebuild_left_items();
        app.reselect_left_terminal(&standalone_tid);

        // "demo" is the project, so no standalone terminal matches it.
        app.agent_filter = Some(TextInput::with_text("demo".to_string()));
        app.rebuild_left_items_for_filter();
        assert!(terminal_row_ids(&app).contains(&project_tid));
        assert!(!terminal_row_ids(&app).contains(&standalone_tid));
        assert!(
            app.selected_left < app.left_rows.len(),
            "the cursor must sit on a row that still exists"
        );
        assert_ne!(
            app.selected_terminal_row().as_deref(),
            Some(standalone_tid.as_str())
        );

        // A query nothing matches empties the list, and the cursor names no row.
        app.agent_filter = Some(TextInput::with_text("zzz-nothing".to_string()));
        app.rebuild_left_items_for_filter();
        assert_eq!(app.left_rows, Vec::<LeftRow>::new());
        assert_eq!(app.selected_terminal_row(), None);
        assert!(app.selected_session().is_none());
    }

    /// A pasted query must land the cursor where typing it does: the row the
    /// paste hides hands the cursor on, so the agent keys keep acting on an agent.
    #[test]
    fn paste_into_the_agent_filter_leaves_the_cursor_on_a_row() {
        let mut app = test_app(default_bindings());
        let now = Utc::now();
        let project_id = app.engine.projects[0].id.clone();
        app.engine.sessions.clear();
        for branch in ["api", "web"] {
            app.engine.sessions.push(filter_test_session(
                &format!("session-{branch}"),
                branch,
                &project_id,
                now,
            ));
        }
        app.rebuild_left_items();
        app.focus = FocusPane::Left;
        app.open_agent_filter();
        app.reselect_left_session("session-web");

        app.handle_paste("api");

        assert_eq!(
            filtered_branches(&app),
            vec!["api".to_string()],
            "the query must hide the row the cursor was on"
        );
        assert!(
            app.selected_left < app.left_rows.len(),
            "the cursor must land on a row that still exists, got {} of {}",
            app.selected_left,
            app.left_rows.len()
        );
        assert!(
            app.selected_session().is_some(),
            "the agent keys must still have an agent to act on"
        );
    }

    /// The journey, keyboard only: the user opens the sidebar filter and types a
    /// query only a TERMINAL matches. The result has to be reachable and
    /// openable, and the query has to stay editable while the cursor is on it.
    #[test]
    fn the_filter_reaches_and_opens_a_matching_terminal_with_the_keyboard_alone() {
        // The `~` collapse needs a home to collapse; a machine without one is
        // `home_path`'s business, not the filter's.
        if home::home_dir().is_none() {
            return;
        }
        let mut app = test_app(default_bindings());
        app.engine.config.terminal.command = "cat".to_string();
        app.engine.config.terminal.args = vec![];
        let (project_tid, _) = app
            .engine
            .create_project_terminal("project-1", 24, 80)
            .expect("project terminal");
        let (standalone_tid, _) = app
            .engine
            .create_standalone_terminal(24, 80)
            .expect("standalone terminal");
        app.engine.config.ui.agent_sort = "manual".to_string();
        app.focus = FocusPane::Left;
        app.rebuild_left_items();

        // The filter opens and the query is typed, exactly as a user would.
        app.handle_key(KeyEvent::new(KeyCode::Char('/'), KeyModifiers::NONE))
            .expect("open the filter");
        app.handle_key(KeyEvent::new(KeyCode::Char('~'), KeyModifiers::NONE))
            .expect("type the query");
        assert_eq!(
            app.agent_filter.as_ref().map(|i| i.text.as_str()),
            Some("~")
        );
        // Only the standalone terminal names a directory, so it is the only
        // row left: no agent and no project terminal matches.
        assert_eq!(
            app.left_rows,
            vec![LeftRow::Terminal(standalone_tid.clone())],
            "the standalone terminal is the one visible result",
        );

        app.handle_key(KeyEvent::new(KeyCode::Down, KeyModifiers::NONE))
            .expect("move down");
        assert_eq!(
            app.selected_terminal_row().as_deref(),
            Some(standalone_tid.as_str()),
            "the cursor must reach the matching terminal"
        );

        // The query is still the thing being typed into, from the terminal row.
        app.handle_key(KeyEvent::new(KeyCode::Char('x'), KeyModifiers::NONE))
            .expect("type on the terminal row");
        assert_eq!(
            app.agent_filter.as_ref().map(|i| i.text.as_str()),
            Some("~x"),
            "a printable key must edit the query, not fire a terminal hotkey"
        );
        app.handle_key(KeyEvent::new(KeyCode::Backspace, KeyModifiers::NONE))
            .expect("correct the query");
        assert_eq!(
            app.agent_filter.as_ref().map(|i| i.text.as_str()),
            Some("~")
        );
        app.handle_key(KeyEvent::new(KeyCode::Down, KeyModifiers::NONE))
            .expect("move down again");
        assert_eq!(
            app.selected_terminal_row().as_deref(),
            Some(standalone_tid.as_str())
        );

        // Enter opens the result and leaves filter mode, exactly as it does for
        // an agent row.
        app.handle_key(KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE))
            .expect("open the terminal");
        assert_eq!(
            app.active_terminal_id.as_deref(),
            Some(standalone_tid.as_str()),
            "enter must open the terminal the cursor is on"
        );
        assert_eq!(app.session_surface, SessionSurface::Terminal);
        assert!(app.agent_filter.is_none(), "opening leaves filter mode");
        // The restored full list keeps the cursor on the terminal that opened,
        // rather than on whatever now sits at the old index.
        assert!(
            terminal_row_ids(&app).contains(&project_tid),
            "the full list is back"
        );
        assert_eq!(
            app.selected_terminal_row().as_deref(),
            Some(standalone_tid.as_str()),
            "the cursor follows the terminal it opened, not its old index"
        );
    }

    /// The terminal list sorted by activity reorders itself as output arrives,
    /// and the cursor stays on the terminal it was on: the row drawn as
    /// selected and the one Enter opens are that terminal, not whichever slid
    /// into its row.
    #[test]
    fn a_terminal_that_moves_above_the_cursor_does_not_take_its_enter() {
        let mut app = test_app(default_bindings());
        app.engine.config.terminal.command = "cat".to_string();
        app.engine.config.terminal.args = vec![];
        app.engine.config.ui.agent_sort = "updated".to_string();
        let (first, _) = app
            .engine
            .create_standalone_terminal(24, 80)
            .expect("first terminal");
        let (second, _) = app
            .engine
            .create_standalone_terminal(24, 80)
            .expect("second terminal");
        let produce_output = |app: &mut App, id: &str| {
            app.engine.companion_terminals[id]
                .client
                .write_bytes(b"x\n")
                .expect("type into the terminal");
            // The terminal's echo and cat's own copy of the line arrive
            // separately; waiting for both keeps a late half from counting as
            // activity in the next terminal's turn.
            let deadline = std::time::Instant::now() + std::time::Duration::from_secs(8);
            let before = app.engine.pty_activity.get(id).copied();
            while app.engine.companion_terminals[id]
                .client
                .visible_text_excerpt(24)
                .lines()
                .filter(|line| *line == "x")
                .count()
                < 2
            {
                assert!(std::time::Instant::now() < deadline, "{id} never echoed");
                std::thread::sleep(std::time::Duration::from_millis(20));
            }
            app.engine.poll_pty_activity();
            assert_ne!(app.engine.pty_activity.get(id).copied(), before);
        };
        produce_output(&mut app, &first);
        app.rebuild_left_items();
        assert_eq!(terminal_row_ids(&app)[0], first);
        app.focus = FocusPane::Left;
        app.reselect_left_terminal(&first);

        produce_output(&mut app, &second);
        app.rebuild_left_items();
        let mut terminal =
            ratatui::Terminal::new(ratatui::backend::TestBackend::new(100, 30)).expect("terminal");
        terminal.draw(|frame| app.render(frame)).expect("render");
        assert_eq!(terminal_row_ids(&app)[0], second, "the list re-sorted");
        app.handle_key(KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE))
            .expect("Enter");

        assert_eq!(app.active_terminal_id.as_deref(), Some(first.as_str()));
    }
    /// Enter from the sidebar on a LIVE agent focuses the windowed TYPEABLE
    /// center pane: no fullscreen, no raw-input target, snapped
    /// to the live edge, typeable through the derived predicate.
    #[test]
    fn enter_from_left_on_a_live_agent_focuses_the_windowed_typeable_pane() {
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
        app.focus = FocusPane::Left;
        // Park the pane in scroll mode so the snap to the live edge is
        // observable (Enter must land at the live edge, not in history).
        app.scroll_mode
            .insert(app.engine.sessions[0].slot_tab_id().to_string());

        app.handle_key(KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE))
            .unwrap();

        assert_eq!(app.focus, FocusPane::Center);
        assert_eq!(
            app.fullscreen_overlay,
            FullscreenOverlay::None,
            "Enter focuses the windowed pane, never fullscreen (decision 9)"
        );
        assert_eq!(app.input_target, InputTarget::None);
        assert!(
            app.center_typeable(),
            "the pane must type into the agent after Enter"
        );
        assert!(
            !app.scroll_mode_active(),
            "Enter must snap the pane to the live edge"
        );
    }

    /// The fullscreen toggle from the sidebar KEEPS reopening fullscreen for
    /// a live agent: only the explicit activate action lands windowed.
    #[test]
    fn ctrl_g_from_left_on_a_live_agent_opens_fullscreen() {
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
        app.focus = FocusPane::Left;

        app.handle_key(KeyEvent::new(KeyCode::Char('g'), KeyModifiers::CONTROL))
            .unwrap();

        assert_eq!(app.input_target, InputTarget::Agent);
        assert_eq!(app.fullscreen_overlay, FullscreenOverlay::Agent);
    }

    #[test]
    fn session_switch_closes_terminal_overlay_but_keeps_pty() {
        let mut app = test_app(default_bindings());

        app.show_companion_terminal();
        app.fullscreen_overlay = FullscreenOverlay::Terminal;

        // Switch to project row (index 0): simulates user clicking a different item.
        app.set_left_selection(0);

        assert_eq!(app.fullscreen_overlay, FullscreenOverlay::None);
        assert_eq!(app.engine.companion_terminals.len(), 1);
    }

    /// The agents pane reaches the same folder browser the palette command
    /// does. The `<n> new agent` flow has no way into a standalone agent, so
    /// the key sits beside it rather than hiding behind the palette.
    ///
    /// With ZERO projects, deliberately: `new_agent` refuses there ("no
    /// projects yet"), and a folder agent needs no project at all, so it must
    /// not inherit that refusal. This is the state a brand new install is in,
    /// and it is exactly when someone reaches for a folder they already have.
    #[test]
    fn the_agents_pane_standalone_key_opens_the_folder_browser_with_no_projects() {
        for key in [
            KeyEvent::new(KeyCode::Char('s'), KeyModifiers::NONE),
            KeyEvent::new(KeyCode::Char('s'), KeyModifiers::CONTROL),
        ] {
            let mut app = test_app(default_bindings());
            app.engine.sessions.clear();
            app.engine.projects.clear();
            app.focus = FocusPane::Left;

            app.handle_key(key).expect("the key must be handled");

            assert_in_the_standalone_name_step(&app, &format!("{key:?}"));
        }
    }

    /// The filter row is a live query over the pane, and the browser covers the
    /// pane it filters: leaving it engaged means coming back to a pruned list
    /// nobody asked for, carrying a query the user has by then forgotten
    /// typing. The chord reaches dux there (the filter's text input rejects
    /// modifier chords), so the action has to close the filter on its way out.
    #[test]
    fn the_standalone_key_closes_the_agent_filter_behind_it() {
        for section in ["agent row", "terminal row"] {
            let mut app = test_app(default_bindings());
            app.focus = FocusPane::Left;
            if section == "terminal row" {
                add_terminal(
                    &mut app,
                    "term-1",
                    dux_core::model::TerminalOwner::Standalone,
                );
                app.reselect_left_terminal("term-1");
            }
            app.open_agent_filter();
            app.handle_key(KeyEvent::new(KeyCode::Char('a'), KeyModifiers::NONE))
                .expect("the letter types into the query");
            assert!(app.agent_filter.is_some(), "{section}: fixture");

            app.handle_key(KeyEvent::new(KeyCode::Char('s'), KeyModifiers::CONTROL))
                .expect("the chord must be handled");

            assert!(
                app.agent_filter.is_none(),
                "{section}: the filter must not survive behind the browser"
            );
            assert_in_the_standalone_name_step(&app, section);
        }
    }

    /// A standalone agent needs nothing selected, so it is creatable from any
    /// row of the pane, a terminal's included.
    #[test]
    fn a_terminal_row_starts_a_standalone_agent_too() {
        let mut app = test_app(default_bindings());
        add_terminal(
            &mut app,
            "term-1",
            dux_core::model::TerminalOwner::Standalone,
        );
        app.focus = FocusPane::Left;
        app.reselect_left_terminal("term-1");

        app.handle_key(KeyEvent::new(KeyCode::Char('s'), KeyModifiers::NONE))
            .expect("the key must be handled");

        assert_in_the_standalone_name_step(&app, "terminal row");
    }

    /// Ctrl-g from the Left pane reopens fullscreen for a live selected agent
    /// and never launches a dormant one.
    #[test]
    fn ctrl_g_from_left_reopens_fullscreen_for_a_live_agent() {
        let mut app = app_with_minimized_typeable_agent();
        app.focus = FocusPane::Left;

        app.handle_key(KeyEvent::new(KeyCode::Char('g'), KeyModifiers::CONTROL))
            .expect("handle key");

        assert_eq!(app.input_target, InputTarget::Agent);
        assert_eq!(app.fullscreen_overlay, FullscreenOverlay::Agent);
        assert_eq!(app.focus, FocusPane::Center);
    }

    #[test]
    fn ctrl_d_on_a_terminal_row_shows_the_close_confirm() {
        let mut app = test_app(default_bindings());
        add_terminal(
            &mut app,
            "term-1",
            dux_core::model::TerminalOwner::Standalone,
        );
        app.focus = FocusPane::Left;
        app.reselect_left_terminal("term-1");

        let ctrl_d = KeyEvent::new(KeyCode::Char('d'), KeyModifiers::CONTROL);
        app.handle_key(ctrl_d).unwrap();

        assert!(
            matches!(
                &app.prompt,
                PromptState::ConfirmDeleteTerminal { terminal_id, .. } if terminal_id == "term-1"
            ),
            "Ctrl+d on a terminal row asks before closing that terminal, got {:?}",
            app.prompt
        );
    }
}
