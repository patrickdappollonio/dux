//! The command palette: opening it, its keys, its selection and caret, and
//! running the row it shows.

use super::mouse_targets::cursor_from_single_line_click;
use super::{
    App, MouseClickTarget, OverlayMouseLayout, PaletteOpenedOver, PromptState, TextInput,
    UI_HINT_KEY,
};
use crate::keybindings::{Action, BindingScope};
use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
use dux_core::statusline::StatusTone;
use std::time::Instant;

impl App {
    /// Open the command palette with an empty query and selection.
    pub(super) fn open_command_palette(&mut self) {
        self.prompt = PromptState::Command {
            input: TextInput::new(),
            selected: 0,
        };
        self.palette_opened_over = PaletteOpenedOver::from_line(self.status.showing());
        self.palette_hint_gen = Some(self.status.set(
            Instant::now(),
            Some(UI_HINT_KEY.to_string()),
            StatusTone::Info,
            "Command palette opened.",
        ));
    }

    fn selected_command_palette_completion(&self, key: KeyEvent) -> Option<String> {
        if key.code != KeyCode::Tab {
            return None;
        }
        match &self.prompt {
            PromptState::Command {
                input, selected, ..
            } => self
                .palette_command_at(&input.text, *selected)
                .and_then(|binding| binding.palette_name)
                .map(str::to_string),
            _ => None,
        }
    }

    fn handle_command_palette_text_key(&mut self, key: KeyEvent) {
        let completion = self.selected_command_palette_completion(key);
        if let PromptState::Command {
            input, selected, ..
        } = &mut self.prompt
        {
            if let Some(command) = completion {
                input.set_text(command);
                *selected = 0;
            } else if key.code == KeyCode::Tab {
                // A tab with no completion leaves the query unchanged.
            } else if input.handle_key(key) {
                *selected = 0;
            }
        }
    }

    pub(super) fn handle_command_palette_prompt_key(&mut self, key: KeyEvent) -> Option<bool> {
        if !matches!(self.prompt, PromptState::Command { .. }) {
            return None;
        }

        self.clamp_command_palette_selection();

        // The palette is always searchable, so close dismisses it immediately.
        // Plain characters belong to its text field, not navigation bindings.
        let is_plain_char =
            matches!(key.code, KeyCode::Char(_)) && !key.modifiers.contains(KeyModifiers::CONTROL);
        let action = if is_plain_char {
            None
        } else {
            self.bindings.lookup(&key, BindingScope::Palette)
        };

        match action {
            Some(Action::CloseOverlay) => {
                self.prompt = PromptState::None;
            }
            Some(Action::MoveDown) => {
                let count = match &self.prompt {
                    PromptState::Command { input, .. } => {
                        self.filtered_palette_commands(&input.text).len()
                    }
                    _ => 0,
                };
                if let PromptState::Command { selected, .. } = &mut self.prompt
                    && *selected + 1 < count
                {
                    *selected += 1;
                }
            }
            Some(Action::MoveUp) => {
                if let PromptState::Command { selected, .. } = &mut self.prompt
                    && *selected > 0
                {
                    *selected -= 1;
                }
            }
            Some(Action::Confirm) => self.execute_selected_command_palette(),
            _ => self.handle_command_palette_text_key(key),
        }

        Some(false)
    }

    /// The command the palette cursor is on: `selected` is stored state and the list
    /// is recomputed on every read, so availability can shrink it. The renderer
    /// clamps the highlight, so the clamped index is resolved, not the raw one.
    fn palette_command_at(
        &self,
        input: &str,
        selected: usize,
    ) -> Option<&crate::keybindings::RuntimeBinding> {
        let commands = self.filtered_palette_commands(input);
        let index = selected.min(commands.len().saturating_sub(1));
        commands.get(index).copied()
    }

    /// Pull a stale `selected` back onto the list as it stands now, so the
    /// stored cursor and the drawn highlight cannot disagree.
    fn clamp_command_palette_selection(&mut self) {
        let count = match &self.prompt {
            PromptState::Command { input, .. } => self.filtered_palette_commands(&input.text).len(),
            _ => return,
        };
        if let PromptState::Command { selected, .. } = &mut self.prompt {
            *selected = (*selected).min(count.saturating_sub(1));
        }
    }

    fn set_command_palette_selection(&mut self, index: usize) {
        let count = match &self.prompt {
            PromptState::Command { input, .. } => self.filtered_palette_commands(&input.text).len(),
            _ => 0,
        };
        if count == 0 {
            return;
        }
        if let PromptState::Command { selected, .. } = &mut self.prompt {
            *selected = index.min(count.saturating_sub(1));
        }
    }

    pub(super) fn set_command_palette_cursor_from_mouse(&mut self, column: u16) {
        let OverlayMouseLayout::Command {
            input: input_area, ..
        } = self.overlay_layout.active
        else {
            return;
        };
        if let PromptState::Command { input, .. } = &mut self.prompt {
            let prefix_width = 2; // "> "
            input.cursor = cursor_from_single_line_click(
                &input.text,
                input.cursor,
                input_area,
                prefix_width,
                column,
            );
        }
    }

    fn execute_selected_command_palette(&mut self) {
        let command = if let PromptState::Command {
            input, selected, ..
        } = &self.prompt
        {
            if let Some(binding) = self.palette_command_at(&input.text, *selected) {
                binding
                    .palette_name
                    .expect("the palette lists only bindings that carry a palette name")
                    .to_string()
            } else {
                input.text.trim().to_string()
            }
        } else {
            String::new()
        };
        self.prompt = PromptState::None;
        if let Err(e) = self.execute_command(&command) {
            self.set_error(format!("{e:#}"));
        }
    }

    pub(super) fn click_command_palette_item(&mut self, index: usize) {
        let double_click = self.register_mouse_click(MouseClickTarget::CommandPalette, Some(index));
        self.set_command_palette_selection(index);
        if double_click {
            self.execute_selected_command_palette();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    use crate::app::test_support::*;
    use crate::app::{LeftItem, ProjectChooserIntent};
    use crate::model::{PrInfo, PrState};
    use crossterm::event::{MouseButton, MouseEventKind};

    #[test]
    fn a_palette_move_under_a_computed_sort_moves_the_row_the_user_sees() {
        let mut app = drag_test_app();
        // Shown as s3, s2, s1, then the quiet s4.
        app.engine.config.ui.agent_sort = "name_desc".to_string();
        select_agent_row(&mut app, "s3");

        app.move_selected_agent(crate::app::reorder::MoveDir::Down);

        let order: Vec<&str> = app.engine.sessions.iter().map(|s| s.id.as_str()).collect();
        assert_eq!(order, vec!["s2", "s3", "s1", "s4"]);
        assert_eq!(app.selected_session().map(|s| s.id.as_str()), Some("s3"));
    }

    #[test]
    fn a_palette_move_is_refused_while_the_search_has_reordered_the_list() {
        // Stored s1, s2, s3; the search shows s2 above s1.
        let mut app = filtered_by_repository("manual", "infra");
        select_agent_row(&mut app, "s2");

        app.move_selected_agent(crate::app::reorder::MoveDir::Down);

        assert_eq!(stored_order(&app), vec!["s1", "s2", "s3", "s4"]);
        assert_eq!(app.engine.config.ui.agent_sort, "manual");
        assert_eq!(
            app.status.message(),
            dux_core::agent_search::REORDER_REFUSED_DURING_SEARCH
        );
    }

    #[test]
    fn a_palette_move_works_when_the_search_kept_the_usual_order() {
        // Shown as s3, s2, s1 without a search; `infra` leaves s2 above s1.
        let mut app = filtered_by_repository("name_desc", "infra");
        select_agent_row(&mut app, "s2");

        app.move_selected_agent(crate::app::reorder::MoveDir::Down);

        assert_eq!(app.engine.config.ui.agent_sort, "manual");
        assert_eq!(stored_order(&app), vec!["s3", "s1", "s2", "s4"]);
    }

    #[test]
    fn a_palette_move_at_the_shown_edge_says_nothing_moved() {
        let mut app = drag_test_app();
        app.engine.config.ui.agent_sort = "name_desc".to_string();
        select_agent_row(&mut app, "s3");

        app.move_selected_agent(crate::app::reorder::MoveDir::Up);

        let order: Vec<&str> = app.engine.sessions.iter().map(|s| s.id.as_str()).collect();
        assert_eq!(order, vec!["s1", "s2", "s3", "s4"]);
        assert_eq!(app.engine.config.ui.agent_sort, "name_desc");
        assert!(
            app.status.message().contains("already at the top"),
            "got {:?}",
            app.status.message()
        );
    }

    #[test]
    fn palette_command_opens_project_worktree_picker() {
        let mut app = test_app(default_bindings());
        // Flat model: new-agent-from-worktree opens the project chooser first;
        // confirming a project then loads that project's worktrees.
        app.execute_command("new-agent-from-worktree").unwrap();
        assert!(matches!(
            app.prompt,
            PromptState::PickProject {
                intent: ProjectChooserIntent::FromWorktree,
                ..
            }
        ));

        app.handle_key(KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE))
            .unwrap();

        match &app.prompt {
            PromptState::PickProjectWorktree(prompt) => {
                assert_eq!(prompt.project.id, app.engine.projects[0].id);
                assert!(prompt.loading);
                assert!(prompt.entries.is_empty());
            }
            other => panic!("expected PickProjectWorktree prompt, got {other:?}"),
        }
    }

    #[test]
    fn command_palette_jk_keys_insert_text_instead_of_navigating() {
        let mut app = test_app(default_bindings());
        app.prompt = PromptState::Command {
            input: TextInput::new(),
            selected: 0,
        };

        // Press 'j': should insert into text, not move selection down.
        app.handle_key(KeyEvent::new(KeyCode::Char('j'), KeyModifiers::NONE))
            .unwrap();
        match &app.prompt {
            PromptState::Command {
                input, selected, ..
            } => {
                assert_eq!(input.text, "j");
                assert_eq!(*selected, 0, "selection should stay at 0, not move down");
            }
            other => panic!("expected command prompt, got {other:?}"),
        }

        // Press 'k': should also insert, not move selection up.
        app.handle_key(KeyEvent::new(KeyCode::Char('k'), KeyModifiers::NONE))
            .unwrap();
        match &app.prompt {
            PromptState::Command { input, .. } => {
                assert_eq!(input.text, "jk");
            }
            other => panic!("expected command prompt, got {other:?}"),
        }
    }

    #[test]
    fn enter_runs_the_highlighted_row_after_availability_shrinks_the_list() {
        // The four terminal-move commands sit in the middle of the matches for
        // `terminal` and vanish with the terminal, so a cursor on the last row
        // is left pointing past the end of the list the user can see.
        let mut app = palette_app("terminal", 0);
        add_shell_terminal(&mut app, None);
        let with_terminal = app.filtered_palette_commands("terminal").len();
        let last = with_terminal - 1;
        app.set_command_palette_selection(last);
        assert_eq!(palette_selection(&app), last);

        app.engine.companion_terminals.clear();
        let commands = app.filtered_palette_commands("terminal");
        assert!(
            commands.len() < with_terminal,
            "the fixture must actually shrink the list"
        );
        let highlighted = commands[commands.len() - 1].palette_name.unwrap();

        assert_eq!(highlighted, "kill-running");
        app.handle_key(KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE))
            .unwrap();

        // Enter must resolve against the clamped list, not the stale index,
        // or it falls back to running the typed text as a command name.
        let status = app.status.most_recent_tui().expect("a status");
        assert!(
            !status.1.contains("Unknown command"),
            "Enter must not report the query as a command: {status:?}"
        );
        assert!(
            status
                .1
                .contains("No running agents or companion terminals"),
            "the highlighted command is what must have run: {status:?}"
        );
    }

    #[test]
    fn the_palette_lists_the_phrase_matches_before_the_loose_ones() {
        // One flat list, and `selected` indexes it directly: the phrase
        // matches in table order, then the looser ones by score.
        let app = test_app(default_bindings());
        assert_eq!(
            palette_names(&app, "agent tab"),
            vec![
                "new-agent-tab",
                "stop-agent-tab",
                "toggle-always-show-tabs",
                "toggle-tab-to-agent",
                "close-tab",
                "move-tab-left",
                "move-tab-right",
                "make-first-tab"
            ]
        );
    }

    #[test]
    fn palette_movement_clamps_at_both_ends() {
        // Eight commands, and the cursor stops at each end of them.
        let mut app = palette_app("agent tab", 0);
        let down = KeyEvent::new(KeyCode::Down, KeyModifiers::NONE);
        let up = KeyEvent::new(KeyCode::Up, KeyModifiers::NONE);

        for expected in [1, 2, 3, 4, 5, 6, 7, 7] {
            app.handle_key(down).unwrap();
            assert_eq!(palette_selection(&app), expected, "moving down");
        }
        for expected in [6, 5, 4, 3, 2, 1, 0, 0] {
            app.handle_key(up).unwrap();
            assert_eq!(palette_selection(&app), expected, "moving up");
        }
        // Crossing from the phrase matches into the loose ones is one step.
        app.handle_key(down).unwrap();
        app.handle_key(down).unwrap();
        app.handle_key(down).unwrap();
        let commands = app.filtered_palette_commands("agent tab");
        assert_eq!(
            commands[palette_selection(&app)].palette_name,
            Some("toggle-tab-to-agent")
        );
    }

    #[test]
    fn clicking_a_palette_row_selects_that_command() {
        let mut app = palette_app("agent tab", 0);
        install_command_overlay(&mut app, 4);

        app.handle_mouse(mouse(MouseEventKind::Down(MouseButton::Left), 20, 9 + 1));
        assert_eq!(palette_selection(&app), 1);
        app.handle_mouse(mouse(MouseEventKind::Down(MouseButton::Left), 20, 9 + 2));
        assert_eq!(
            palette_names(&app, "agent tab")[palette_selection(&app)],
            "toggle-always-show-tabs"
        );
    }

    #[test]
    fn command_palette_navigation_and_close_follow_palette_bindings() {
        let mut app = test_app(bindings_with_overrides(&[
            (Action::MoveDown, &["ctrl-n"]),
            (Action::MoveUp, &["ctrl-e"]),
            (Action::CloseOverlay, &["ctrl-q"]),
        ]));
        app.prompt = PromptState::Command {
            input: TextInput::new(),
            selected: 0,
        };

        app.handle_key(KeyEvent::new(KeyCode::Char('n'), KeyModifiers::CONTROL))
            .expect("move down");
        let PromptState::Command { selected, .. } = &app.prompt else {
            panic!("expected command palette");
        };
        assert_eq!(*selected, 1);

        app.handle_key(KeyEvent::new(KeyCode::Char('e'), KeyModifiers::CONTROL))
            .expect("move up");
        let PromptState::Command { selected, .. } = &app.prompt else {
            panic!("expected command palette");
        };
        assert_eq!(*selected, 0);

        app.handle_key(KeyEvent::new(KeyCode::Char('q'), KeyModifiers::CONTROL))
            .expect("close command palette");
        assert!(matches!(app.prompt, PromptState::None));
    }

    #[test]
    fn command_palette_tab_completes_the_selected_command() {
        let mut app = test_app(default_bindings());
        let mut input = TextInput::new();
        input.set_text("resource-mon".to_string());
        app.prompt = PromptState::Command { input, selected: 0 };

        tap(&mut app, KeyCode::Tab);

        let PromptState::Command { input, selected } = &app.prompt else {
            panic!("expected command palette");
        };
        assert_eq!(input.text, "resource-monitor");
        assert_eq!(*selected, 0);
    }

    #[test]
    fn command_palette_hides_current_pr_command_without_known_pr() {
        let app = test_app(default_bindings());
        let commands = app.filtered_palette_commands("open-current-pr");

        assert!(commands.is_empty());
    }

    #[test]
    fn command_palette_shows_current_pr_command_with_known_pr() {
        let mut app = test_app(default_bindings());
        app.engine.agent_prs.insert(
            "session-1".to_string(),
            vec![crate::model::AgentPr::found(
                &PrInfo {
                    number: 42,
                    state: PrState::Merged,
                    title: "Demo PR".to_string(),
                    host: "github.com".to_string(),
                    owner_repo: "owner/repo".to_string(),
                    url: "https://github.com/owner/repo/pull/42".to_string(),
                    ..Default::default()
                },
                chrono::Utc::now(),
            )],
        );

        let commands = app.filtered_palette_commands("open-current-pr");

        assert_eq!(commands.len(), 1);
        assert_eq!(commands[0].palette_name, Some("open-current-pr"));
        assert_eq!(
            app.current_pr_info().map(|pr| pr.url.as_str()),
            Some("https://github.com/owner/repo/pull/42")
        );
    }

    #[test]
    fn command_palette_hides_terminal_move_commands_without_a_terminal() {
        let app = test_app(default_bindings());
        // No companion terminals -> the move-terminal-* commands are not offered.
        assert!(app.filtered_palette_commands("move-terminal-up").is_empty());
        assert!(
            app.filtered_palette_commands("move-terminal-top")
                .is_empty()
        );
        // The agent move commands are always offered (never gated).
        assert!(!app.filtered_palette_commands("move-agent-up").is_empty());
        assert!(
            !app.filtered_palette_commands("move-agent-bottom")
                .is_empty()
        );
    }

    /// One command manages an agent's pull requests. It needs the integration
    /// on (off, nothing shows them) and an agent with a branch, and NOT `gh`:
    /// hiding and detaching touch no network, and a pull request must never
    /// outlive the ability to remove it.
    #[test]
    fn command_palette_offers_pull_requests_for_an_agent_with_a_branch_while_the_integration_is_on()
    {
        let mut app = test_app(default_bindings());
        assert!(
            !palette_names(&app, "pull-requests").contains(&"pull-requests"),
            "the integration is off"
        );
        app.engine.github_integration_enabled = true;
        assert!(
            palette_names(&app, "pull-requests").contains(&"pull-requests"),
            "offered without gh"
        );
        app.engine.sessions[0].workspace = dux_core::model::AgentWorkspace::Folder(
            dux_core::model::FolderWorkspace::chosen("/tmp/notes".to_string()),
        );
        assert!(
            palette_names(&app, "pull-requests").contains(&"pull-requests"),
            "a standalone agent also takes manually attached pull requests"
        );
    }

    /// Refreshing pull request information is offered wherever an agent has
    /// pull request features, absent where it has none, and refuses with a
    /// sentence while GitHub cannot be asked.
    #[test]
    fn command_palette_refreshes_pull_requests_only_where_an_agent_has_them() {
        let mut app = test_app(default_bindings());
        assert!(
            !palette_names(&app, "refresh-pull-requests").contains(&"refresh-pull-requests"),
            "a managed agent whose project has no GitHub repository dux can ask has none"
        );
        app.engine.pr_own_repos.insert(
            "session-1".to_string(),
            dux_core::git::GitHubRemote {
                host: "github.com".to_string(),
                owner_repo: "acme/repo".to_string(),
            },
        );
        assert!(
            palette_names(&app, "refresh-pull-requests").contains(&"refresh-pull-requests"),
            "a managed agent with a GitHub repository has it"
        );
        app.execute_command("refresh-pull-requests")
            .expect("the command runs");
        let (tone, text) = app.status.most_recent_tui().expect("a status");
        assert_eq!(tone, StatusTone::Error, "{text}");
        assert!(text.contains("integration is turned off"), "{text}");

        app.engine.sessions[0].workspace = dux_core::model::AgentWorkspace::Folder(
            dux_core::model::FolderWorkspace::chosen("/tmp/notes".to_string()),
        );
        assert!(
            !palette_names(&app, "refresh-pull-requests").contains(&"refresh-pull-requests"),
            "a standalone agent with nothing attached has none"
        );
        attach_in_memory(&mut app, &pinned_stored_pr("session-1"));
        assert!(
            palette_names(&app, "refresh-pull-requests").contains(&"refresh-pull-requests"),
            "an attached pull request brings it back"
        );
    }

    /// While an attach is resolving for the selected agent, the engine refuses
    /// every one of that agent's pull-request operations, so the palette stops
    /// offering them. A background PR check (`PrCheck`) is not the same thing
    /// and takes nothing away.
    #[test]
    fn command_palette_hides_the_pull_request_commands_while_an_attach_is_resolving() {
        let mut app = test_app(default_bindings());
        app.engine.github_integration_enabled = true;
        app.engine.gh_status = dux_core::model::GhStatus::Available;
        attach_in_memory(&mut app, &pinned_stored_pr("session-1"));
        assert!(
            palette_names(&app, "pull-requests").contains(&"pull-requests"),
            "pull-requests is offered before the attach starts"
        );

        app.engine
            .mark_in_flight(dux_core::engine::InFlightKey::PrAttach(
                "session-1".to_string(),
            ));
        assert!(
            !palette_names(&app, "pull-requests").contains(&"pull-requests"),
            "pull-requests must be hidden while an attach is resolving for this agent"
        );
        assert!(
            !palette_names(&app, "refresh-pull-requests").contains(&"refresh-pull-requests"),
            "refresh-pull-requests must be hidden while an attach is resolving for this agent"
        );

        // Another agent's attach is not this agent's business.
        app.engine
            .clear_in_flight(&dux_core::engine::InFlightKey::PrAttach(
                "session-1".to_string(),
            ));
        app.engine
            .mark_in_flight(dux_core::engine::InFlightKey::PrAttach(
                "session-2".to_string(),
            ));
        // A background check for this very agent blocks nothing either.
        app.engine
            .mark_in_flight(dux_core::engine::InFlightKey::PrCheck(
                "session-1".to_string(),
            ));
        assert!(
            palette_names(&app, "pull-requests").contains(&"pull-requests"),
            "pull-requests comes back once this agent's attach is done"
        );
    }

    #[test]
    fn command_palette_shows_terminal_move_commands_with_a_terminal() {
        let mut app = test_app(default_bindings());
        add_shell_terminal(&mut app, None);
        assert!(!app.filtered_palette_commands("move-terminal-up").is_empty());
    }

    #[test]
    fn command_palette_gates_new_agent_from_pr_on_github_availability() {
        let mut app = test_app(default_bindings());

        app.engine.github_integration_enabled = true;
        app.engine.gh_status = crate::model::GhStatus::NotInstalled;
        let unavailable_names = app
            .filtered_palette_commands("pr")
            .into_iter()
            .filter_map(|binding| binding.palette_name)
            .collect::<Vec<_>>();
        assert!(!unavailable_names.contains(&"new-agent-from-pr"));

        app.engine.gh_status = crate::model::GhStatus::Available;
        let available_names = app
            .filtered_palette_commands("pr")
            .into_iter()
            .filter_map(|binding| binding.palette_name)
            .collect::<Vec<_>>();
        assert!(available_names.contains(&"new-agent-from-pr"));

        app.engine.github_integration_enabled = false;
        let disabled_names = app
            .filtered_palette_commands("pr")
            .into_iter()
            .filter_map(|binding| binding.palette_name)
            .collect::<Vec<_>>();
        assert!(!disabled_names.contains(&"new-agent-from-pr"));
    }

    #[test]
    fn mouse_click_command_palette_row_selects_then_double_click_executes() {
        let mut app = test_app(default_bindings());
        app.prompt = PromptState::Command {
            input: TextInput::with_text("help".to_string()),
            selected: 0,
        };
        install_command_overlay(&mut app, 1);

        app.handle_mouse(mouse(MouseEventKind::Down(MouseButton::Left), 15, 9));
        assert!(matches!(
            app.prompt,
            PromptState::Command { selected: 0, .. }
        ));

        app.handle_mouse(mouse(MouseEventKind::Down(MouseButton::Left), 15, 9));
        assert!(matches!(app.prompt, PromptState::None));
        assert_eq!(app.help_scroll, Some(0));
    }

    #[test]
    fn mouse_click_command_palette_input_moves_cursor_and_keyboard_inserts_there() {
        let mut app = test_app(default_bindings());
        app.prompt = PromptState::Command {
            input: TextInput::with_text("help".to_string()),
            selected: 0,
        };
        install_command_overlay(&mut app, 1);

        app.handle_mouse(mouse(MouseEventKind::Down(MouseButton::Left), 19, 7));
        app.handle_key(KeyEvent::new(KeyCode::Char('X'), KeyModifiers::NONE))
            .unwrap();

        match &app.prompt {
            PromptState::Command { input, .. } => {
                assert_eq!(input.text, "heXlp");
                assert_eq!(input.cursor, 3);
            }
            other => panic!("expected command prompt, got {other:?}"),
        }
    }

    /// The palette's own "opened" hint must not be what the command clears: the
    /// user opened the palette to clear the message they were looking at.
    #[test]
    fn clearing_the_status_line_from_the_palette_clears_what_was_showing_before_it() {
        let mut app = test_app(default_bindings());
        app.set_info("something happened");
        app.open_command_palette();
        app.prompt = PromptState::None;
        app.execute_command("clear-status-line")
            .expect("the command runs");
        assert_eq!(app.status.message(), "", "the line is empty");

        app.execute_command("clear-status-line")
            .expect("the command runs");
        assert_eq!(app.status.message(), "The status line is already clear.");
    }

    /// Only what was on screen when the palette opened is cleared: a message
    /// that arrived behind the palette's own hint was never seen.
    #[test]
    fn clearing_from_the_palette_keeps_a_message_that_arrived_while_it_was_open() {
        let mut app = test_app(default_bindings());
        app.open_command_palette();
        app.set_info("arrived while the palette was open");
        app.prompt = PromptState::None;
        app.execute_command("clear-status-line")
            .expect("the command runs");
        assert_eq!(app.status.message(), "arrived while the palette was open");
    }

    /// The palette's hint replaces a hint on the same key in place, so retiring
    /// it is the whole clear, and the confirmation queued behind takes the line.
    #[test]
    fn clearing_from_the_palette_over_a_hint_keeps_the_confirmation_behind_it() {
        let mut app = test_app(default_bindings());
        app.set_ui_hint("A hint about the interface.");
        app.set_info("a confirmation waiting its turn");
        app.open_command_palette();
        app.prompt = PromptState::None;
        app.execute_command("clear-status-line")
            .expect("the command runs");
        assert_eq!(app.status.message(), "a confirmation waiting its turn");
    }

    /// Ctrl-p keeps opening the palette while the pane is typeable.
    #[test]
    fn ctrl_p_still_opens_the_palette_while_typeable() {
        let mut app = app_with_minimized_typeable_agent();

        tap_center(&mut app, KeyCode::Char('p'), KeyModifiers::CONTROL);

        assert!(
            matches!(app.prompt, PromptState::Command { .. }),
            "the palette chord belongs to dux even while the pane is typeable"
        );
    }

    /// Select the agent row carrying `id` in the sidebar as it is drawn now.
    fn select_agent_row(app: &mut App, id: &str) {
        app.rebuild_left_items();
        app.selected_left = app
            .left_items()
            .iter()
            .position(|item| match item {
                LeftItem::Session(i) => app.engine.sessions[*i].id == id,
                LeftItem::Terminal(_) | LeftItem::InactiveToggle => false,
            })
            .expect("the agent has a row");
    }
    #[test]
    fn tab_completes_and_enter_runs_the_first_loose_match() {
        let mut app = palette_app("agent tab", 3);
        app.handle_key(KeyEvent::new(KeyCode::Tab, KeyModifiers::NONE))
            .unwrap();
        match &app.prompt {
            PromptState::Command { input, .. } => {
                assert_eq!(input.text, "toggle-tab-to-agent");
            }
            other => panic!("expected the palette, got {other:?}"),
        }

        let mut app = palette_app("agent tab", 3);
        let before = app.engine.config.ui.tab_reaches_agent;
        app.handle_key(KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE))
            .unwrap();
        assert!(matches!(app.prompt, PromptState::None));
        assert_ne!(
            app.engine.config.ui.tab_reaches_agent, before,
            "Enter on the first loose match must run that command"
        );
    }

    #[test]
    fn clicks_land_on_the_right_command_at_the_top_of_the_list() {
        let (mut app, list, offset) = scrolled_palette("agent tab", 0);
        assert_eq!(offset, 0);
        click_palette_row(&mut app, list, 1);
        assert_eq!(palette_selection(&app), 1);
    }

    #[test]
    fn clicks_land_on_the_right_command_once_the_list_has_scrolled() {
        // Selecting the last command scrolls the first three off the top, so a
        // click has to be read through the renderer's own offset.
        let (mut app, list, offset) = scrolled_palette("agent tab", 4);
        assert_eq!(offset, 3, "the fixture must have scrolled");
        click_palette_row(&mut app, list, 0);
        assert_eq!(
            palette_names(&app, "agent tab")[palette_selection(&app)],
            "toggle-tab-to-agent"
        );
        click_palette_row(&mut app, list, 1);
        assert_eq!(
            palette_names(&app, "agent tab")[palette_selection(&app)],
            "close-tab"
        );
    }
}
