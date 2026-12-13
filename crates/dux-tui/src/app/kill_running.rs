//! The Kill Running prompt: its keys, search, footer actions, hover and the
//! sentence a finished kill puts on the status line.

use super::modal::{ModalKeyStep, binding_lookup_is_suppressed, modal_key_step};
use super::mouse_targets::cursor_from_single_line_click;
use super::{
    App, FocusStep, KillRunningFocus, KillRunningFooterAction, KillRunningPrompt,
    OverlayMouseLayout, PromptState, SearchableList,
};
use crate::keybindings::{Action, BindingScope};
use crossterm::event::KeyEvent;
use dux_core::pty::ScrollDirection;
use dux_core::text::count_of;

impl App {
    fn close_kill_running_prompt(&mut self) {
        let should_close = match &mut self.prompt {
            PromptState::KillRunning(prompt) => {
                if prompt.list.exit_search_clearing_filter() {
                    Self::clamp_kill_running_prompt(prompt);
                    false
                } else {
                    true
                }
            }
            _ => false,
        };
        if should_close {
            self.prompt = PromptState::None;
            self.set_info("Closed Kill Running. No agents or terminals were killed.");
        }
    }

    fn move_kill_running_selection(&mut self, direction: ScrollDirection) {
        let PromptState::KillRunning(prompt) = &mut self.prompt else {
            return;
        };
        if !matches!(prompt.focus, KillRunningFocus::List) {
            return;
        }
        if direction == ScrollDirection::Down {
            let count = Self::visible_kill_running_indices(prompt).len();
            prompt.list.move_down(count);
        } else {
            prompt.list.move_up();
        }
    }

    fn move_kill_running_focus(&mut self, direction: FocusStep) {
        let shown = self.kill_running_footer_shown();
        let PromptState::KillRunning(prompt) = &mut self.prompt else {
            return;
        };
        prompt.focus = match prompt.focus {
            KillRunningFocus::List => {
                Self::next_kill_running_footer_action(prompt, &shown, None, direction)
            }
            KillRunningFocus::Footer(action) => {
                Self::next_kill_running_footer_action(prompt, &shown, Some(action), direction)
            }
        };
    }

    /// Which kill-list footer buttons the last frame drew; a button clipped off a
    /// narrow dialog is published empty. Before the first frame nothing is hidden.
    pub(crate) fn kill_running_footer_shown(
        &self,
    ) -> impl Fn(KillRunningFooterAction) -> bool + use<> {
        let rects = match self.overlay_layout.active {
            OverlayMouseLayout::KillRunning {
                cancel_button,
                hovered_button,
                selected_button,
                visible_button,
                ..
            } => Some([
                cancel_button,
                hovered_button,
                selected_button,
                visible_button,
            ]),
            _ => None,
        };
        move |action| {
            let index = match action {
                KillRunningFooterAction::Cancel => 0,
                KillRunningFooterAction::Hovered => 1,
                KillRunningFooterAction::Selected => 2,
                KillRunningFooterAction::Visible => 3,
            };
            rects.is_none_or(|rects| !rects[index].is_empty())
        }
    }

    fn confirm_kill_running_prompt(&mut self) {
        let focus = match &self.prompt {
            PromptState::KillRunning(prompt) => prompt.focus,
            _ => return,
        };
        match focus {
            KillRunningFocus::List => self.toggle_hovered_kill_running_selection(),
            KillRunningFocus::Footer(action) => {
                self.execute_kill_running_footer_action(action);
            }
        }
    }

    fn handle_kill_running_search_key(&mut self, key: KeyEvent) {
        if let PromptState::KillRunning(prompt) = &mut self.prompt {
            prompt.list.edit_filter(|filter| filter.handle_key(key));
            Self::clamp_kill_running_prompt(prompt);
        }
    }

    pub(super) fn handle_kill_running_prompt_key(
        &mut self,
        key: KeyEvent,
    ) -> std::option::Option<bool> {
        if !matches!(self.prompt, PromptState::KillRunning(..)) {
            return None;
        }

        let is_searching = matches!(
            self.prompt,
            PromptState::KillRunning(KillRunningPrompt {
                list: SearchableList {
                    searching: true,
                    ..
                },
                ..
            })
        );
        let action = if binding_lookup_is_suppressed(
            key,
            if is_searching {
                crate::app::modal::TextFieldFocus::Field
            } else {
                crate::app::modal::TextFieldFocus::Elsewhere
            },
            self.extended_keys,
        ) {
            None
        } else {
            self.bindings.lookup(&key, BindingScope::RuntimeKill)
        };

        match action {
            Some(Action::CloseOverlay) => {
                self.close_kill_running_prompt();
            }
            Some(Action::SearchToggle) if !is_searching => {
                if let PromptState::KillRunning(prompt) = &mut self.prompt {
                    prompt.list.begin_search();
                    prompt.focus = KillRunningFocus::List;
                }
            }
            Some(Action::MoveDown) => {
                self.move_kill_running_selection(ScrollDirection::Down);
            }
            Some(Action::MoveUp) => {
                self.move_kill_running_selection(ScrollDirection::Up);
            }
            Some(Action::FocusNext) => {
                self.move_kill_running_focus(FocusStep::Forward);
            }
            Some(Action::FocusPrev) => {
                self.move_kill_running_focus(FocusStep::Backward);
            }
            Some(Action::ToggleMarked) => {
                self.toggle_hovered_kill_running_selection();
            }
            Some(Action::Confirm) => {
                // Confirm marks the highlighted row without leaving search, or
                // activates the focused footer action.
                self.confirm_kill_running_prompt();
            }
            _ => {
                if is_searching {
                    self.handle_kill_running_search_key(key);
                }
            }
        }

        Some(false)
    }

    pub(super) fn handle_confirm_kill_running_prompt_key(&mut self, key: KeyEvent) -> Option<bool> {
        let PromptState::ConfirmKillRunning(prompt) = &mut self.prompt else {
            return None;
        };
        let answer = prompt.focus.answer();
        let action = self.bindings.lookup(&key, BindingScope::Dialog);
        match modal_key_step(action, key, crate::app::modal::TextFieldFocus::Elsewhere) {
            ModalKeyStep::Close => {
                let previous = prompt.previous.clone();
                self.prompt = PromptState::KillRunning(previous);
                self.set_info(
                    "Kill cancelled. Your running agents and companion terminals are unchanged.",
                );
            }
            ModalKeyStep::MoveFocus(_) => prompt.focus = prompt.focus.toggled(),
            ModalKeyStep::Confirm | ModalKeyStep::ActivateFocus => {
                return Some(self.resolve_confirm_kill_running(answer));
            }
            ModalKeyStep::FallThroughToField => {}
        }
        Some(false)
    }

    pub(super) fn set_kill_running_hovered(&mut self, visible_index: usize) {
        if let PromptState::KillRunning(prompt) = &mut self.prompt {
            let count = Self::visible_kill_running_indices(prompt).len();
            if count == 0 {
                prompt.list.selected = 0;
                return;
            }
            prompt.list.selected = visible_index.min(count.saturating_sub(1));
            prompt.focus = KillRunningFocus::List;
        }
    }

    pub(super) fn set_kill_running_search_cursor_from_mouse(&mut self, column: u16) {
        let OverlayMouseLayout::KillRunning {
            input: Some(input_area),
            ..
        } = self.overlay_layout.active
        else {
            return;
        };
        if let PromptState::KillRunning(prompt) = &mut self.prompt {
            prompt.list.filter.cursor = cursor_from_single_line_click(
                &prompt.list.filter.text,
                prompt.list.filter.cursor,
                input_area,
                2,
                column,
            );
            prompt.list.searching = true;
            prompt.focus = KillRunningFocus::List;
        }
    }

    pub(super) fn toggle_hovered_kill_running_selection(&mut self) {
        let target_id = match &self.prompt {
            PromptState::KillRunning(prompt) => {
                let visible = Self::visible_kill_running_indices(prompt);
                visible
                    .get(prompt.list.selected)
                    .and_then(|&index| prompt.runtimes.get(index))
                    .map(|runtime| runtime.id.clone())
            }
            _ => None,
        };

        let Some(target_id) = target_id else {
            self.set_error(
                "No running agent or terminal is highlighted. Move to a visible row first.",
            );
            return;
        };

        if let PromptState::KillRunning(prompt) = &mut self.prompt
            && !prompt.selected_ids.insert(target_id.clone())
        {
            prompt.selected_ids.remove(&target_id);
        }
    }

    pub(super) fn execute_kill_running_footer_action(&mut self, action: KillRunningFooterAction) {
        let enabled = match &self.prompt {
            PromptState::KillRunning(prompt) => Self::kill_running_footer_enabled(prompt, action),
            _ => true,
        };
        if !enabled {
            if matches!(action, KillRunningFooterAction::Selected) {
                // The mark key is the one the bindings hold, since the list's
                // footer names the same key it tells the user to press.
                self.set_info(format!(
                    "Select one or more runtimes before using Kill Selected. Press {} to mark the highlighted row.",
                    self.bindings.label_for(Action::ToggleMarked),
                ));
            }
            return;
        }
        match action {
            KillRunningFooterAction::Cancel => {
                self.prompt = PromptState::None;
                self.set_info("Closed Kill Running. No agents or terminals were killed.");
            }
            _ => {
                if let Some(action) = action.action() {
                    self.open_confirm_kill_running_action(action);
                }
            }
        }
    }

    pub(crate) fn kill_running_footer_enabled(
        prompt: &KillRunningPrompt,
        action: KillRunningFooterAction,
    ) -> bool {
        match action {
            KillRunningFooterAction::Cancel => true,
            KillRunningFooterAction::Selected => !prompt.selected_ids.is_empty(),
            KillRunningFooterAction::Hovered | KillRunningFooterAction::Visible => {
                !Self::visible_kill_running_indices(prompt).is_empty()
            }
        }
    }

    fn next_kill_running_footer_action(
        prompt: &KillRunningPrompt,
        shown: &impl Fn(KillRunningFooterAction) -> bool,
        current: Option<KillRunningFooterAction>,
        direction: FocusStep,
    ) -> KillRunningFocus {
        const ACTIONS: [KillRunningFooterAction; 4] = [
            KillRunningFooterAction::Cancel,
            KillRunningFooterAction::Hovered,
            KillRunningFooterAction::Selected,
            KillRunningFooterAction::Visible,
        ];

        let enabled: Vec<KillRunningFooterAction> = ACTIONS
            .into_iter()
            .filter(|action| Self::kill_running_footer_enabled(prompt, *action) && shown(*action))
            .collect();

        if enabled.is_empty() {
            return KillRunningFocus::List;
        }

        match current {
            None => {
                if direction == FocusStep::Forward {
                    KillRunningFocus::Footer(enabled[0])
                } else {
                    KillRunningFocus::Footer(
                        *enabled.last().expect("an empty footer returned above"),
                    )
                }
            }
            Some(current) => {
                let Some(index) = enabled.iter().position(|action| *action == current) else {
                    return if direction == FocusStep::Forward {
                        KillRunningFocus::Footer(enabled[0])
                    } else {
                        KillRunningFocus::Footer(
                            *enabled.last().expect("an empty footer returned above"),
                        )
                    };
                };
                if direction == FocusStep::Forward {
                    if index + 1 < enabled.len() {
                        KillRunningFocus::Footer(enabled[index + 1])
                    } else {
                        KillRunningFocus::List
                    }
                } else if index > 0 {
                    KillRunningFocus::Footer(enabled[index - 1])
                } else {
                    KillRunningFocus::List
                }
            }
        }
    }
}

/// The status line after a Kill Running confirmation: what was killed, and how
/// much of the selection had already exited before the kill reached it.
pub(super) fn killed_runtime_message(
    agents: usize,
    terminals: usize,
    already_gone: usize,
) -> String {
    let mut pieces = Vec::new();
    if agents > 0 {
        pieces.push(count_of(agents, "agent"));
    }
    if terminals > 0 {
        pieces.push(count_of(terminals, "terminal"));
    }
    let killed = pieces.join(" and ");
    let gone = if already_gone > 0 {
        let verb = if already_gone == 1 { "was" } else { "were" };
        format!(
            " {} {verb} already gone.",
            count_of(already_gone, "selected runtime")
        )
    } else {
        String::new()
    };
    format!(
        "Killed {killed}.{gone} In-progress CLI work was stopped, but the worktree files are \
         still available for review or relaunch."
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::app::test_support::*;
    use crate::app::{
        AgentSession, ConfirmAnswer, KillRunningAction, KillableRuntimeKind, ProviderKind,
        RuntimeTargetId, SearchableList, TextInput,
    };
    use crate::keybindings::RuntimeBindings;
    use crate::model::SessionStatus;
    use crate::pty::PtyClient;
    use chrono::Utc;
    use crossterm::event::{KeyCode, KeyModifiers, MouseButton, MouseEventKind};
    use dux_core::ids::{TabId, TabIdRef};
    use ratatui::layout::Rect;

    #[test]
    fn kill_running_footer_navigation_does_not_change_marked_rows() {
        let mut app = test_app(default_bindings());
        app.prompt = PromptState::KillRunning(kill_running_search_prompt());
        let before = match &app.prompt {
            PromptState::KillRunning(prompt) => prompt.selected_ids.clone(),
            _ => unreachable!(),
        };

        app.handle_key(KeyEvent::new(KeyCode::Tab, KeyModifiers::NONE))
            .expect("move focus to footer");

        let PromptState::KillRunning(prompt) = &app.prompt else {
            panic!("expected kill-running prompt");
        };
        assert!(matches!(prompt.focus, KillRunningFocus::Footer(_)));
        assert_eq!(prompt.selected_ids, before);
    }

    /// The kill list's sentence names the key bound to marking a row, so a
    /// rebound mark key is the one it tells the user to press.
    #[test]
    fn the_kill_list_sentence_names_the_bound_mark_key() {
        let mut keys = crate::config::KeysConfig::default();
        keys.bindings
            .insert("toggle_marked".to_string(), vec!["x".to_string()]);
        let mut app = test_app(RuntimeBindings::from_keys_config(&keys));
        app.prompt =
            kill_running_prompt(KillRunningFocus::Footer(KillRunningFooterAction::Selected));
        app.execute_kill_running_footer_action(KillRunningFooterAction::Selected);
        assert_eq!(
            app.status.text(),
            "Select one or more runtimes before using Kill Selected. Press x to mark the highlighted row."
        );
    }

    #[test]
    fn open_kill_running_requires_live_runtimes() {
        let mut app = test_app(default_bindings());

        app.open_kill_running();

        assert!(matches!(app.prompt, PromptState::None));
        assert_eq!(app.status.tone(), crate::statusline::StatusTone::Error);
        assert!(app.status.text().contains("No running agents"));
    }

    #[test]
    fn open_kill_running_snapshots_agents_and_terminals() {
        let mut app = test_app(default_bindings());
        let worktree_path = app.engine.sessions[0]
            .managed_worktree()
            .expect("managed test session")
            .to_string();
        let worktree = std::path::Path::new(&worktree_path);
        let args = vec!["-c".to_string(), "sleep 5".to_string()];
        app.engine.providers.insert(
            app.engine.sessions[0].slot_tab_id().to_owned(),
            PtyClient::spawn("/bin/sh", &args, worktree, 24, 80, 1_000).expect("spawn agent"),
        );
        app.engine.companion_terminals.insert(
            "term-1".to_string(),
            crate::app::CompanionTerminal {
                owner: dux_core::model::TerminalOwner::Session(app.engine.sessions[0].id.clone()),
                label: "shell".to_string(),
                foreground_cmd: Some("python".to_string()),
                client: PtyClient::spawn("/bin/sh", &args, worktree, 24, 80, 1_000)
                    .expect("spawn terminal"),
                sort_order: 1,
                created_at: chrono::Utc::now(),
            },
        );

        let project_id = app.engine.projects[0].id.clone();
        crate::app::test_support::add_terminal(
            &mut app,
            "term-project",
            dux_core::model::TerminalOwner::Project(project_id),
        );
        crate::app::test_support::add_terminal(
            &mut app,
            "term-standalone",
            dux_core::model::TerminalOwner::Standalone,
        );

        app.open_kill_running();

        match &app.prompt {
            PromptState::KillRunning(prompt) => {
                assert_eq!(prompt.runtimes.len(), 4);
                let agent = prompt
                    .runtimes
                    .iter()
                    .find(|runtime| matches!(runtime.id, RuntimeTargetId::Agent(_)))
                    .expect("agent runtime");
                assert_eq!(agent.label, "Codex");
                assert_eq!(
                    agent.context,
                    dux_core::prose::Prose::new()
                        .text("on agent ")
                        .quoted("agent-branch")
                        .text(" under project ")
                        .quoted("demo")
                );

                let terminal = prompt
                    .runtimes
                    .iter()
                    .find(|runtime| runtime.label == "python")
                    .expect("terminal runtime");
                assert_eq!(terminal.label, "python");
                assert_eq!(
                    terminal.context,
                    dux_core::prose::Prose::new()
                        .text("on agent ")
                        .quoted("agent-branch")
                        .text(" under project ")
                        .quoted("demo")
                );

                let context_of = |id: &str| {
                    prompt
                        .runtimes
                        .iter()
                        .find(|runtime| runtime.id == RuntimeTargetId::Terminal(id.to_string()))
                        .unwrap_or_else(|| panic!("runtime {id}"))
                        .context
                        .clone()
                };
                assert_eq!(
                    context_of("term-project"),
                    dux_core::prose::Prose::new()
                        .text("at the repo root of project ")
                        .quoted("demo")
                );
                assert_eq!(
                    context_of("term-standalone"),
                    dux_core::prose::Prose::new().text("standalone, in .")
                );
            }
            other => panic!("expected kill-running prompt, got {other:?}"),
        }
    }

    #[test]
    fn kill_running_terminal_label_deduplicates_term_prefix() {
        let mut app = test_app(default_bindings());
        let worktree_path = app.engine.sessions[0]
            .managed_worktree()
            .expect("managed test session")
            .to_string();
        let worktree = std::path::Path::new(&worktree_path);
        let args = vec!["-c".to_string(), "sleep 5".to_string()];
        app.engine.companion_terminals.insert(
            "term-1".to_string(),
            crate::app::CompanionTerminal {
                owner: dux_core::model::TerminalOwner::Session(app.engine.sessions[0].id.clone()),
                label: "shell".to_string(),
                foreground_cmd: Some("TERM sleep".to_string()),
                client: PtyClient::spawn("/bin/sh", &args, worktree, 24, 80, 1_000)
                    .expect("spawn terminal"),
                sort_order: 1,
                created_at: chrono::Utc::now(),
            },
        );

        let runtimes = app.running_runtime_snapshot();
        let terminal = runtimes
            .iter()
            .find(|runtime| matches!(runtime.id, RuntimeTargetId::Terminal(_)))
            .expect("terminal runtime");
        assert_eq!(terminal.label, "sleep");
    }

    #[test]
    fn kill_running_footer_buttons_stay_inside_the_dialog_at_80_columns() {
        use ratatui::Terminal;
        use ratatui::backend::TestBackend;

        let mut app = test_app(default_bindings());
        app.prompt = kill_running_prompt(KillRunningFocus::List);
        let mut terminal = Terminal::new(TestBackend::new(80, 24)).expect("terminal");
        terminal.draw(|frame| app.render(frame)).expect("render");

        let OverlayMouseLayout::KillRunning {
            list,
            cancel_button,
            hovered_button,
            selected_button,
            visible_button,
            ..
        } = app.overlay_layout.active
        else {
            panic!("expected the kill-running layout");
        };
        // The list sits one border column inside the dialog on each side.
        let (left, right) = (list.x - 1, list.right() + 1);
        let buttons = [
            cancel_button,
            hovered_button,
            selected_button,
            visible_button,
        ];
        for button in buttons {
            assert!(
                button.width > 0 && button.x >= left && button.right() <= right,
                "{button:?} must sit inside the dialog spanning {left}..{right}"
            );
        }
        for pair in buttons.windows(2) {
            assert!(
                pair[0].right() < pair[1].x,
                "adjacent buttons need a gap: {pair:?}"
            );
        }
    }

    #[test]
    fn a_kill_running_button_clipped_off_a_narrow_dialog_cannot_take_focus() {
        use ratatui::Terminal;
        use ratatui::backend::TestBackend;

        let mut app = test_app(default_bindings());
        app.prompt =
            kill_running_prompt(KillRunningFocus::Footer(KillRunningFooterAction::Visible));
        let mut terminal = Terminal::new(TestBackend::new(40, 24)).expect("terminal");
        terminal.draw(|frame| app.render(frame)).expect("render");
        let OverlayMouseLayout::KillRunning { visible_button, .. } = app.overlay_layout.active
        else {
            panic!("expected the kill-running layout");
        };
        assert!(
            visible_button.is_empty(),
            "the width must clip Kill Visible"
        );
        let focus = |app: &App| match &app.prompt {
            PromptState::KillRunning(prompt) => prompt.focus,
            other => panic!("expected kill-running prompt, got {other:?}"),
        };
        assert_eq!(
            focus(&app),
            KillRunningFocus::List,
            "focus cannot stay on a button that is not drawn"
        );

        app.handle_key(KeyEvent::new(KeyCode::BackTab, KeyModifiers::SHIFT))
            .unwrap();
        assert_eq!(
            focus(&app),
            KillRunningFocus::Footer(KillRunningFooterAction::Hovered),
            "stepping back from the list skips the hidden button"
        );
    }

    #[test]
    fn kill_running_tab_focus_reaches_cancel_button() {
        let mut app = test_app(default_bindings());
        app.prompt = kill_running_prompt(KillRunningFocus::List);

        app.handle_key(KeyEvent::new(KeyCode::Tab, KeyModifiers::NONE))
            .unwrap();

        match &app.prompt {
            PromptState::KillRunning(prompt) => {
                assert_eq!(
                    prompt.focus,
                    KillRunningFocus::Footer(KillRunningFooterAction::Cancel)
                );
            }
            other => panic!("expected kill-running prompt, got {other:?}"),
        }
    }

    #[test]
    fn kill_running_footer_skips_kill_selected_when_nothing_is_marked() {
        let mut app = test_app(default_bindings());
        app.prompt =
            kill_running_prompt(KillRunningFocus::Footer(KillRunningFooterAction::Hovered));

        app.handle_key(KeyEvent::new(KeyCode::Tab, KeyModifiers::NONE))
            .unwrap();

        match &app.prompt {
            PromptState::KillRunning(prompt) => {
                assert_eq!(
                    prompt.focus,
                    KillRunningFocus::Footer(KillRunningFooterAction::Visible)
                );
            }
            other => panic!("expected kill-running prompt, got {other:?}"),
        }
    }

    #[test]
    fn kill_running_search_keeps_hidden_selection() {
        let mut app = test_app(default_bindings());
        let selected_id = RuntimeTargetId::Agent("session-1".to_string());
        app.prompt = PromptState::KillRunning(KillRunningPrompt {
            runtimes: vec![
                sample_runtime(
                    selected_id.clone(),
                    KillableRuntimeKind::Agent,
                    "alpha-agent",
                    "demo / codex / alpha-agent",
                ),
                sample_runtime(
                    RuntimeTargetId::Terminal("term-1".to_string()),
                    KillableRuntimeKind::Terminal,
                    "beta-shell",
                    "demo / alpha-agent",
                ),
            ],
            list: SearchableList::new(),
            selected_ids: std::iter::once(selected_id.clone()).collect(),
            focus: KillRunningFocus::List,
        });

        app.handle_key(KeyEvent::new(KeyCode::Char('/'), KeyModifiers::NONE))
            .unwrap();
        for ch in ['b', 'e', 't', 'a'] {
            app.handle_key(KeyEvent::new(KeyCode::Char(ch), KeyModifiers::NONE))
                .unwrap();
        }
        app.handle_key(KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE))
            .unwrap();

        let PromptState::KillRunning(prompt) = &app.prompt else {
            panic!("expected kill-running prompt");
        };
        let visible = App::visible_kill_running_indices(prompt);
        assert_eq!(visible.len(), 1);
        assert!(prompt.selected_ids.contains(&selected_id));

        app.handle_key(KeyEvent::new(KeyCode::Esc, KeyModifiers::NONE))
            .unwrap();
        let PromptState::KillRunning(prompt) = &app.prompt else {
            panic!("expected kill-running prompt");
        };
        assert!(prompt.selected_ids.contains(&selected_id));
    }

    #[test]
    fn kill_visible_only_kills_filtered_rows() {
        let mut app = test_app(default_bindings());
        let worktree_path = app.engine.sessions[0]
            .managed_worktree()
            .expect("managed test session")
            .to_string();
        let worktree = std::path::Path::new(&worktree_path);
        std::fs::create_dir_all(app.engine.paths.worktrees_root.join("other"))
            .expect("other worktree");
        let now = Utc::now();
        app.engine.sessions.push(AgentSession {
            id: "session-2".to_string(),
            slot_tab_id: "session-2-slot".to_string(),
            provider: ProviderKind::from_str("claude"),
            title: None,
            started_providers: Vec::new(),
            desired_running: false,
            auto_reopen_enabled: true,
            status: SessionStatus::Detached,
            created_at: now,
            updated_at: now,
            last_focused_tab: None,
            workspace: dux_core::model::AgentWorkspace::Managed(
                dux_core::model::ManagedWorkspace {
                    project_id: app.engine.projects[0].id.clone(),
                    project_path: Some(app.engine.projects[0].path.clone()),
                    source_branch: "main".to_string(),
                    branch_name: "beta-agent".to_string(),
                    initial_branch: "beta-agent".to_string(),
                    branch_provenance: dux_core::model::BranchProvenance::CreatedByDux,
                    worktree_path: app
                        .engine
                        .paths
                        .worktrees_root
                        .join("other")
                        .display()
                        .to_string(),
                },
            ),
        });
        let args = vec!["-c".to_string(), "sleep 5".to_string()];
        app.engine.providers.insert(
            TabId::new("session-1-slot"),
            PtyClient::spawn("/bin/sh", &args, worktree, 24, 80, 1_000).expect("spawn first"),
        );
        app.engine.providers.insert(
            TabId::new("session-2-slot"),
            PtyClient::spawn("/bin/sh", &args, worktree, 24, 80, 1_000).expect("spawn second"),
        );

        app.prompt = PromptState::KillRunning(KillRunningPrompt {
            runtimes: app.running_runtime_snapshot(),
            list: SearchableList {
                filter: TextInput::with_text("beta".to_string()),
                searching: false,
                selected: 0,
            },
            selected_ids: std::iter::once(RuntimeTargetId::Agent("session-1".to_string()))
                .collect(),
            focus: KillRunningFocus::Footer(KillRunningFooterAction::Visible),
        });

        app.open_confirm_kill_running_action(KillRunningAction::Visible);
        app.resolve_confirm_kill_running(ConfirmAnswer::Confirm);

        assert!(
            app.engine
                .providers
                .contains_key(TabIdRef::new("session-1-slot"))
        );
        assert!(
            !app.engine
                .providers
                .contains_key(TabIdRef::new("session-2-slot"))
        );
    }

    #[test]
    fn mouse_click_kill_running_row_toggles_selection() {
        let mut app = test_app(default_bindings());
        let runtime_id = RuntimeTargetId::Agent("session-1".to_string());
        app.prompt = PromptState::KillRunning(KillRunningPrompt {
            runtimes: vec![sample_runtime(
                runtime_id.clone(),
                KillableRuntimeKind::Agent,
                "agent-branch",
                "demo / codex / agent-branch",
            )],
            list: SearchableList::new(),
            selected_ids: std::collections::HashSet::new(),
            focus: KillRunningFocus::List,
        });
        install_kill_running_overlay(&mut app, 1);

        app.handle_mouse(mouse(MouseEventKind::Down(MouseButton::Left), 12, 6));

        match &app.prompt {
            PromptState::KillRunning(prompt) => {
                assert!(prompt.selected_ids.contains(&runtime_id));
            }
            other => panic!("expected kill-running prompt, got {other:?}"),
        }
    }

    #[test]
    fn mouse_click_kill_selected_button_opens_confirmation() {
        let mut app = test_app(default_bindings());
        let runtime_id = RuntimeTargetId::Agent("session-1".to_string());
        app.prompt = PromptState::KillRunning(KillRunningPrompt {
            runtimes: vec![sample_runtime(
                runtime_id.clone(),
                KillableRuntimeKind::Agent,
                "agent-branch",
                "demo / codex / agent-branch",
            )],
            list: SearchableList::new(),
            selected_ids: std::iter::once(runtime_id).collect(),
            focus: KillRunningFocus::Footer(KillRunningFooterAction::Selected),
        });
        install_kill_running_overlay(&mut app, 1);

        // Buttons activate on mouse-up (with the cursor still inside the
        // originally-pressed button), so a click is Down+Up at the same
        // coordinates.
        app.handle_mouse(mouse(MouseEventKind::Down(MouseButton::Left), 47, 16));
        app.handle_mouse(mouse(MouseEventKind::Up(MouseButton::Left), 47, 16));

        match &app.prompt {
            PromptState::ConfirmKillRunning(confirm_prompt) => {
                assert_eq!(confirm_prompt.action, KillRunningAction::Selected);
                assert_eq!(confirm_prompt.target_ids.len(), 1);
            }
            other => panic!("expected confirm kill prompt, got {other:?}"),
        }
    }

    /// Killing one of an agent's tabs from the kill list is judged against the
    /// agent's whole row: a browser that was looking only at the agent's
    /// terminal when its connection was lost is in the way and named, and
    /// nothing is killed.
    #[test]
    fn the_kill_list_refuses_a_tab_over_a_browser_that_was_looking_only_at_the_agents_terminal() {
        let mut app = test_app(default_bindings());
        let session_id = app.engine.sessions[0].id.clone();
        insert_extra_tab(&mut app, &session_id, "tab-1");
        crate::app::test_support::lost_while_looking_from_a_browser(&app, "term-7", &session_id);
        let mut confirm = confirm_kill_running_prompt();
        confirm.target_ids = vec![RuntimeTargetId::Tab("tab-1".to_string())];
        app.prompt = PromptState::ConfirmKillRunning(confirm);

        app.resolve_confirm_kill_running(ConfirmAnswer::Confirm);

        match &app.prompt {
            PromptState::ConfirmKillRunning(confirm) => {
                assert_eq!(confirm.attached.len(), 1, "{:?}", confirm.attached);
                assert_eq!(confirm.attached[0].address.as_deref(), Some("10.0.0.7"));
            }
            other => panic!("the kill dialog reopens naming the browser, got {other:?}"),
        }
    }

    /// Kill-running is deliberately not part of this rule and keeps its footer
    /// buttons.
    #[test]
    fn kill_running_keeps_its_footer_buttons() {
        use super::super::modal::layout_publishes_confirm_button;

        let mut app = test_app(default_bindings());
        app.prompt = PromptState::KillRunning(KillRunningPrompt {
            runtimes: Vec::new(),
            list: SearchableList::new(),
            selected_ids: std::collections::HashSet::new(),
            focus: KillRunningFocus::List,
        });
        render_once(&mut app);
        assert!(
            layout_publishes_confirm_button(&app.overlay_layout.active),
            "kill-running's footer buttons are distinct actions, not a confirm/cancel pair"
        );
    }

    #[test]
    fn kill_running_search_moves_marks_and_escapes_in_one_press() {
        let mut app = test_app(default_bindings());
        app.prompt = PromptState::KillRunning(kill_running_search_prompt());
        begin_search(&mut app);
        type_text(&mut app, "beta");
        let (searching, filter, _, visible) = kill_running_state(&app);
        assert!(searching && filter == "beta");
        assert_eq!(visible, 2);

        tap(&mut app, KeyCode::Down);
        let (_, _, selected, _) = kill_running_state(&app);
        assert_eq!(selected, 1);

        // Confirm acts on the highlighted row. For this picker "picking" a row
        // means marking it, and search stays on so the user can keep filtering.
        tap(&mut app, KeyCode::Enter);
        let PromptState::KillRunning(prompt) = &app.prompt else {
            panic!("expected the kill-running picker");
        };
        assert!(
            prompt
                .selected_ids
                .contains(&RuntimeTargetId::Terminal("term-2".to_string())),
            "the confirm key must mark the highlighted row while searching"
        );

        tap(&mut app, KeyCode::Esc);
        let (searching, filter, _, visible) = kill_running_state(&app);
        assert!(!searching && filter.is_empty());
        assert_eq!(visible, 3);

        tap(&mut app, KeyCode::Esc);
        assert!(matches!(app.prompt, PromptState::None));
    }

    #[test]
    fn killed_runtime_message_counts_and_agrees_with_its_verb() {
        assert_eq!(
            super::killed_runtime_message(1, 0, 1),
            "Killed 1 agent. 1 selected runtime was already gone. In-progress CLI work was \
             stopped, but the worktree files are still available for review or relaunch."
        );
        assert_eq!(
            super::killed_runtime_message(3, 2, 3),
            "Killed 3 agents and 2 terminals. 3 selected runtimes were already gone. \
             In-progress CLI work was stopped, but the worktree files are still available for \
             review or relaunch."
        );
        assert_eq!(
            super::killed_runtime_message(0, 1, 0),
            "Killed 1 terminal. In-progress CLI work was stopped, but the worktree files are \
             still available for review or relaunch."
        );
    }

    fn kill_running_search_prompt() -> KillRunningPrompt {
        KillRunningPrompt {
            runtimes: vec![
                sample_runtime(
                    RuntimeTargetId::Agent("session-1".to_string()),
                    KillableRuntimeKind::Agent,
                    "alpha-agent",
                    "demo / codex / alpha-agent",
                ),
                sample_runtime(
                    RuntimeTargetId::Terminal("term-1".to_string()),
                    KillableRuntimeKind::Terminal,
                    "beta-one",
                    "demo / alpha-agent",
                ),
                sample_runtime(
                    RuntimeTargetId::Terminal("term-2".to_string()),
                    KillableRuntimeKind::Terminal,
                    "beta-two",
                    "demo / alpha-agent",
                ),
            ],
            list: SearchableList::new(),
            selected_ids: std::collections::HashSet::new(),
            focus: KillRunningFocus::List,
        }
    }

    fn install_kill_running_overlay(app: &mut App, items: usize) {
        app.overlay_layout.active = OverlayMouseLayout::KillRunning {
            input: Some(Rect::new(12, 4, 70, 1)),
            list: Rect::new(12, 6, 70, 8),
            items,
            offset: 0,
            cancel_button: Rect::new(12, 16, 14, 3),
            hovered_button: Rect::new(28, 16, 16, 3),
            selected_button: Rect::new(46, 16, 17, 3),
            visible_button: Rect::new(65, 16, 15, 3),
        };
    }

    fn kill_running_state(app: &App) -> (bool, String, usize, usize) {
        let PromptState::KillRunning(prompt) = &app.prompt else {
            panic!("expected the kill-running picker, got {:?}", app.prompt);
        };
        (
            prompt.list.searching,
            prompt.list.filter.text.clone(),
            prompt.list.selected,
            App::visible_kill_running_indices(prompt).len(),
        )
    }
}
