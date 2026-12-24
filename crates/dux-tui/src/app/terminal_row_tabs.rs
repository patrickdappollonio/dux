//! A project or standalone terminal row with several shells: one row of the
//! agents list, its tabs drawn in the same strip an agent's terminal dock
//! uses, and the same keys, palette commands and drag acting on them.

use super::reorder::{MoveDir, move_in_order};
use super::{App, ConfirmFocus, PromptState, StatusTone, WholeTerminalRow};
use crate::keybindings::Action;
use dux_core::model::TerminalOwner;
use dux_core::status_text::StatusText;

fn row_make_first_refusal() -> StatusText {
    dux_core::status_text![
        "A terminal has no first tab that starts it: every tab is a shell of its own. \
         To put a tab first, move it with ",
        n("move-tab-left"),
        "."
    ]
}

impl App {
    /// The tabs of `terminal_id`'s project or standalone row, in order, or the
    /// terminal alone when it is in no row; empty for an agent's terminal.
    pub(crate) fn terminal_row_tabs(&self, terminal_id: &str) -> Vec<String> {
        if let Some((_, row)) = self.engine.terminal_rows.row_of(terminal_id) {
            return row
                .tabs
                .iter()
                .filter(|tab| self.engine.companion_terminals.contains_key(tab.as_str()))
                .cloned()
                .collect();
        }
        match self.engine.companion_terminals.get(terminal_id) {
            Some(terminal) if terminal.owner.is_list_row() => vec![terminal_id.to_string()],
            _ => Vec::new(),
        }
    }

    /// [`Self::terminal_row_tabs`] as the row's strip draws them: the closing
    /// ones too, each in its place.
    pub(crate) fn terminal_row_strip_tabs(&self, terminal_id: &str) -> Vec<String> {
        if let Some((_, row)) = self.engine.terminal_rows.row_of(terminal_id) {
            return row
                .tabs
                .iter()
                .filter(|tab| self.is_drawn_terminal(tab))
                .cloned()
                .collect();
        }
        self.terminal_row_tabs(terminal_id)
    }

    /// How many tabs of terminal row `row_id` are closing.
    pub(crate) fn terminal_row_closing_tabs(&self, row_id: &str) -> usize {
        self.engine.terminal_rows.get(row_id).map_or(0, |row| {
            row.tabs.iter().filter(|tab| self.is_closing(tab)).count()
        })
    }

    pub(crate) fn open_terminal_row_tabs(&self, row_id: &str) -> Vec<String> {
        self.engine
            .terminal_rows
            .get(row_id)
            .map_or_else(Vec::new, |row| {
                row.tabs
                    .iter()
                    .filter(|tab| self.engine.companion_terminals.contains_key(tab.as_str()))
                    .cloned()
                    .collect()
            })
    }

    /// Close the terminal-close dialog once its terminal, or its row, is gone, a
    /// whole-row dialog once what it would do changed, a tab's close dialog once
    /// its tab left or started closing elsewhere, and a force-stop dialog once
    /// what it would force-stop has exited, as Cancel would; true when it closed.
    pub(crate) fn close_dialog_whose_terminal_went(&mut self) -> bool {
        let gone = self.dialog_target_went();
        if gone {
            self.cancel_prompt();
        }
        gone
    }

    /// Whether what the open close or force-stop dialog would act on is gone or
    /// changed, as [`Self::close_dialog_whose_terminal_went`] reads it.
    pub(crate) fn dialog_target_went(&self) -> bool {
        match &self.prompt {
            PromptState::ConfirmDeleteTerminal {
                whole_row: Some(row),
                ..
            } => {
                self.engine.terminal_rows.get(&row.row_id).is_none()
                    || self.open_terminal_row_tabs(&row.row_id).len() != row.open
                    || self.terminal_row_closing_tabs(&row.row_id) != row.closing
            }
            PromptState::ConfirmCloseTab {
                session_id,
                tab_id,
                on_closing: dux_core::engine::OnClosing::Leave,
                ..
            } => self.is_closing(tab_id) || !self.session_tab_ids(session_id).contains(tab_id),
            PromptState::ConfirmDeleteTerminal {
                terminal_id,
                on_closing: dux_core::engine::OnClosing::Leave,
                ..
            } => !self.engine.companion_terminals.contains_key(terminal_id),
            PromptState::ConfirmDeleteTerminal {
                terminal_id,
                on_closing: dux_core::engine::OnClosing::ForceStop,
                ..
            }
            | PromptState::ConfirmCloseTab {
                tab_id: terminal_id,
                on_closing: dux_core::engine::OnClosing::ForceStop,
                ..
            } => !self.is_closing(terminal_id),
            _ => false,
        }
    }

    pub(crate) fn terminal_row_key(&self, terminal_id: &str) -> String {
        self.engine
            .terminal_row_id(terminal_id)
            .unwrap_or(terminal_id)
            .to_string()
    }

    /// The selected terminal row's tabs as its strip draws them.
    pub(crate) fn selected_terminal_row_tabs(&self) -> Vec<String> {
        self.selected_row_first_tab()
            .map_or_else(Vec::new, |first| self.terminal_row_strip_tabs(&first))
    }

    pub(crate) fn strip_terminal_ids(&self) -> Vec<String> {
        if self.selected_row_first_tab().is_some() {
            return self.selected_terminal_row_tabs();
        }
        self.selected_session()
            .map_or_else(Vec::new, |session| self.dock_strip_ids(&session.id))
    }

    /// The engine row id a strip drag belongs to: the selected terminal row's, or
    /// the selected agent's id.
    pub(crate) fn strip_row_id(&self) -> Option<String> {
        if let Some(first) = self.selected_row_first_tab() {
            return Some(self.terminal_row_key(&first));
        }
        self.selected_session().map(|session| session.id.clone())
    }

    pub(crate) fn remember_shown_row_tab(&mut self, terminal_id: &str) {
        let key = self.terminal_row_key(terminal_id);
        self.terminal_row_shown.insert(key, terminal_id.to_string());
    }

    /// `add-terminal-tab`, and the new-tab key on a terminal row: open another
    /// shell as the last tab of the selected terminal row and show it.
    pub(crate) fn add_terminal_row_tab(&mut self) {
        let Some(first) = self.selected_row_first_tab() else {
            self.set_status_text(
                StatusTone::Error,
                dux_core::status_text![
                    "Select a project or standalone terminal in the agents list, then run ",
                    n("add-terminal-tab"),
                    " again to open another shell in it. An agent opens another terminal with ",
                    n("new-terminal-for-agent"),
                    "."
                ],
            );
            return;
        };
        let Some(row_id) = self.engine.terminal_row_id(&first).map(str::to_string) else {
            self.set_status_text(
                StatusTone::Error,
                dux_core::status_text![
                    "This terminal takes no other tabs. Open a new terminal with ",
                    n("new-standalone-terminal"),
                    " or ",
                    n("new-terminal-for-project"),
                    " instead."
                ],
            );
            return;
        };
        if let Some(full) = self.engine.terminal_row_full_refusal(&row_id) {
            self.set_error(full);
            return;
        }
        let owner = self
            .engine
            .terminal_rows
            .get(&row_id)
            .map_or(TerminalOwner::Standalone, |row| row.owner.clone());
        if let Err(in_the_way) = self
            .engine
            .check_admission(&self.engine.inside_admission(&owner))
        {
            self.set_error(self.engine.terminal_refusal(&in_the_way));
            return;
        }
        let (rows, cols) = self.pty_size_for_launch();
        let Some(created) = self.row_add_terminal_tab(&row_id, rows, cols) else {
            return;
        };
        match created {
            // No confirmation: the new pill and its prompt fill the center pane.
            Ok((terminal_id, _label)) => self.activate_new_terminal(&terminal_id),
            Err(err) => self.set_error(super::sessions::terminal_launch_failure(
                "Could not open another tab in the terminal",
                &err,
            )),
        }
    }

    /// `close-terminal-tabs`, and the delete key on a terminal row: ask once before
    /// closing all its tabs; a row of one tab asks as closing that terminal does.
    pub(crate) fn confirm_close_terminal_row(&mut self) {
        let Some(first) = self.selected_row_first_tab() else {
            self.set_status_text(
                StatusTone::Error,
                dux_core::status_text![
                    "Select a project or standalone terminal in the agents list, then run ",
                    n("close-terminal-tabs"),
                    " again to close it."
                ],
            );
            return;
        };
        let tabs = self.terminal_row_tabs(&first);
        let row_id = self.engine.terminal_row_id(&first).map(str::to_string);
        // A row with a closing tab is closed whole: its live tabs politely, the
        // closing ones force-stopped, as the dialog says.
        let closing = row_id
            .as_deref()
            .map_or(0, |row| self.terminal_row_closing_tabs(row));
        let (Some(row_id), true) = (row_id, tabs.len() > 1 || closing > 0) else {
            self.confirm_close_focused_terminal();
            return;
        };
        let Some(label) = self
            .engine
            .companion_terminals
            .get(&first)
            .map(|terminal| terminal.label.clone())
            .or_else(|| self.closing_label(&first))
        else {
            return;
        };
        let foreground_cmd = tabs
            .iter()
            .filter_map(|tab| self.engine.companion_terminals.get(tab))
            .find_map(|tab| tab.foreground_cmd.clone());
        self.prompt = PromptState::ConfirmDeleteTerminal {
            terminal_id: first.clone(),
            terminal_label: label,
            foreground_cmd,
            focus: ConfirmFocus::Cancel,
            attached: Vec::new(),
            whole_row: Some(WholeTerminalRow {
                open: tabs.len(),
                closing,
                row_id,
            }),
            on_closing: dux_core::engine::OnClosing::Leave,
        };
    }

    /// On a row of several tabs the delete key closes them all, so its hint says so.
    pub(crate) fn name_the_row_delete_key(&self, hints: &mut [(String, &'static str)]) {
        if self.selected_terminal_row_tabs().len() < 2 {
            return;
        }
        let key = self.bindings.label_for(Action::DeleteSession);
        if let Some(hint) = hints.iter_mut().find(|(label, _)| *label == key) {
            hint.1 = "Close tabs";
        }
    }

    pub(crate) fn refuse_make_row_tab_first(&mut self) {
        self.set_status_text(StatusTone::Error, row_make_first_refusal());
    }

    /// Move the shown tab of the selected terminal row one place toward the start
    /// (`MoveDir::Up`) or the end (`MoveDir::Down`) of its strip.
    pub(crate) fn move_terminal_row_tab(&mut self, dir: MoveDir) {
        let Some(shown) = self.selected_terminal_row() else {
            return;
        };
        let order = self.terminal_row_tabs(&shown);
        if order.len() < 2 {
            self.set_info("This terminal has one tab; there is nothing to reorder.");
            return;
        }
        let Some(index) = order.iter().position(|id| *id == shown) else {
            return;
        };
        let moved = move_in_order(&order, index, dir);
        if moved == order {
            let end = if dir == MoveDir::Up { "left" } else { "right" };
            self.set_info(format!(
                "That tab is already at the {end} end of the strip, so nothing moved."
            ));
            return;
        }
        self.apply_terminal_row_order(&shown, &order, &moved);
    }

    pub(crate) fn apply_terminal_row_order(
        &mut self,
        moved_id: &str,
        before: &[String],
        after: &[String],
    ) {
        if after == before {
            return;
        }
        let Some(row_id) = self.engine.terminal_row_id(moved_id).map(str::to_string) else {
            return;
        };
        let Some(stored) = self.row_reorder_terminal_row_tabs(&row_id, after.to_vec()) else {
            return;
        };
        if let Err(err) = stored {
            self.set_error(format!("Could not reorder the terminal's tabs. {err}"));
            return;
        }
        // The row's first tab names it in the list, and it may have changed.
        self.rebuild_left_items();
        let label = self
            .engine
            .companion_terminals
            .get(moved_id)
            .map(|terminal| terminal.label.clone());
        let place = after.iter().position(|id| id == moved_id).map(|i| i + 1);
        match (label, place) {
            (Some(label), Some(place)) => self.set_status_text(
                StatusTone::Info,
                dux_core::status_text![
                    "Moved ",
                    q(label),
                    format!(" to place {place} of {} among its tabs.", after.len())
                ],
            ),
            _ => self.set_info("Reordered the terminal's tabs."),
        }
    }
}

#[cfg(test)]
mod tests {
    use crate::app::test_support::{default_bindings, test_app};
    use crate::app::{App, CenterMode, ConfirmAnswer, FocusPane, LeftItem, PromptState};
    use crate::theme::FocusState;
    use crossterm::event::{
        KeyCode, KeyEvent, KeyModifiers, MouseButton, MouseEvent, MouseEventKind,
    };
    use ratatui::Terminal;
    use ratatui::backend::TestBackend;
    use ratatui::layout::Rect;
    use ratatui::style::{Color, Modifier};
    use std::time::{Duration, Instant};

    /// A standalone terminal row of `tabs` shells running `cat`, selected,
    /// with focus on the center pane.
    fn app_with_a_terminal_row(tabs: usize) -> (App, String) {
        let mut app = test_app(default_bindings());
        app.engine.config.terminal.command = "cat".to_string();
        app.engine.config.terminal.args = Vec::new();
        let (first, _) = app
            .engine
            .create_standalone_terminal(24, 80)
            .expect("standalone");
        let row = app
            .engine
            .terminal_row_id(&first)
            .expect("the terminal's row")
            .to_string();
        for _ in 1..tabs {
            app.engine
                .create_terminal_row_tab(&row, 24, 80)
                .expect("another tab");
        }
        app.rebuild_left_items();
        let item = terminal_items(&app)[0];
        app.select_left_agent_item(item);
        app.center_mode = CenterMode::Agent;
        app.focus = FocusPane::Center;
        app.reconcile_center_target();
        (app, row)
    }

    fn terminal_items(app: &App) -> Vec<usize> {
        app.left_items()
            .iter()
            .enumerate()
            .filter(|(_, item)| matches!(item, LeftItem::Terminal(_)))
            .map(|(index, _)| index)
            .collect()
    }

    fn tabs(app: &App, row: &str) -> Vec<String> {
        app.open_terminal_row_tabs(row)
    }

    fn draw(app: &mut App) -> String {
        let mut terminal = Terminal::new(TestBackend::new(140, 44)).expect("terminal");
        terminal.draw(|frame| app.render(frame)).expect("render");
        let buffer = terminal.backend().buffer();
        (0..buffer.area.height)
            .map(|y| {
                (0..buffer.area.width)
                    .map(|x| buffer[(x, y)].symbol().to_string())
                    .collect::<String>()
            })
            .collect::<Vec<_>>()
            .join("\n")
    }

    fn status(app: &App) -> String {
        app.status
            .most_recent_tui()
            .map_or_else(String::new, |(_, message)| message.clone())
    }

    fn key(code: KeyCode, modifiers: KeyModifiers) -> KeyEvent {
        KeyEvent::new(code, modifiers)
    }

    /// Draw the selected terminal row into a `width`-wide frame and return its
    /// label row and the terminal pane's top border row.
    fn folder_rows(app: &mut App, width: u16) -> (String, String) {
        let area = Rect::new(0, 0, width, 20);
        let mut terminal = Terminal::new(TestBackend::new(width, 20)).expect("terminal");
        terminal
            .draw(|frame| app.render_terminal_row(frame, area, FocusState::Focused))
            .expect("render frame");
        let buf = terminal.backend().buffer();
        let row = |y: u16| -> String {
            (0..width)
                .map(|x| buf[(x, y)].symbol().to_string())
                .collect()
        };
        (row(0), row(1))
    }

    /// Four tabs, the second active and the third working: one label row with
    /// the pane opening under the active tab.
    #[test]
    fn folder_terminal_row_tabs_render_one_row_and_an_opening() {
        let (mut app, row) = app_with_a_terminal_row(4);
        let ids = tabs(&app, &row);
        app.active_terminal_id = Some(ids[1].clone());
        app.engine
            .companion_terminals
            .get_mut(&ids[2])
            .expect("the third terminal")
            .label = "tail".to_string();
        app.engine
            .companion_terminals
            .get_mut(&ids[2])
            .expect("the third terminal")
            .foreground_cmd = Some("tail".to_string());
        app.start_time = Instant::now()
            .checked_sub(Duration::from_millis(160))
            .expect("the monotonic clock reads past the offset a test steps back");

        let (label, border) = folder_rows(&mut app, 143);
        assert_eq!(
            label.trim_end(),
            "    1   terminal 1     │ 2   terminal 2   │   3 ⠋ tail       4   terminal 4"
        );
        assert_eq!(
            border,
            "╭──────────────────────╯                  ╰─────────────────────────────────────────────────────────────────────────────────────────Terminal 2╮"
        );
    }

    /// At 120 columns the fourth tab is hidden behind a trailing ellipsis.
    #[test]
    fn folder_terminal_row_tabs_narrow_strip_marks_the_hidden_tab() {
        let (mut app, row) = app_with_a_terminal_row(4);
        let ids = tabs(&app, &row);
        app.active_terminal_id = Some(ids[1].clone());
        app.engine
            .companion_terminals
            .get_mut(&ids[2])
            .expect("the third terminal")
            .label = "tail".to_string();
        app.engine
            .companion_terminals
            .get_mut(&ids[2])
            .expect("the third terminal")
            .foreground_cmd = Some("tail".to_string());
        app.start_time = Instant::now()
            .checked_sub(Duration::from_millis(160))
            .expect("the monotonic clock reads past the offset a test steps back");

        let (label, border) = folder_rows(&mut app, 68);
        assert_eq!(
            label.trim_end(),
            "    1   terminal 1     │ 2   terminal 2   │   3 ⠋ tail     …"
        );
        assert_eq!(
            border,
            "╭──────────────────────╯                  ╰──────────────Terminal 2╮"
        );
    }

    #[test]
    fn a_row_of_three_tabs_is_one_list_row_with_a_strip_of_three_pills() {
        let (mut app, row) = app_with_a_terminal_row(3);
        assert_eq!(terminal_items(&app).len(), 1, "one row in the list");
        let screen = draw(&mut app);
        assert!(screen.contains("3 tabs"), "{screen}");
        let pills: Vec<String> = app
            .mouse_layout
            .dock_pills
            .iter()
            .map(|(id, _)| id.clone())
            .collect();
        assert_eq!(pills, tabs(&app, &row), "{screen}");
        assert_eq!(
            app.selected_terminal_row().as_ref(),
            tabs(&app, &row).first(),
            "the row opens on its first tab"
        );
        if std::env::var_os("DUX_PRINT_SCREEN").is_some() {
            println!("{screen}");
        }
    }

    #[test]
    fn a_row_says_running_when_any_of_its_tabs_runs_something() {
        let (mut app, row) = app_with_a_terminal_row(2);
        let second = tabs(&app, &row)[1].clone();
        let screen = draw(&mut app);
        assert!(!screen.contains("Running"), "{screen}");
        app.engine
            .companion_terminals
            .get_mut(&second)
            .expect("the second tab")
            .foreground_cmd = Some("vim".to_string());
        let screen = draw(&mut app);
        assert!(screen.contains("Running"), "{screen}");
    }

    #[test]
    fn the_tab_keys_walk_a_rows_tabs_and_the_row_remembers_the_one_shown() {
        let (mut app, row) = app_with_a_terminal_row(3);
        let ids = tabs(&app, &row);
        draw(&mut app);
        app.handle_key(key(KeyCode::Right, KeyModifiers::CONTROL))
            .unwrap();
        assert_eq!(app.selected_terminal_row(), Some(ids[1].clone()));
        assert_eq!(app.active_terminal_id, Some(ids[1].clone()));
        app.handle_key(key(KeyCode::Left, KeyModifiers::CONTROL))
            .unwrap();
        app.handle_key(key(KeyCode::Left, KeyModifiers::CONTROL))
            .unwrap();
        assert_eq!(app.selected_terminal_row(), Some(ids[2].clone()), "wraps");

        // Away to the agent and back: the row shows the tab it showed.
        let agent = app
            .left_items()
            .iter()
            .position(|item| matches!(item, LeftItem::Session(_)))
            .expect("the agent's row");
        app.select_left_agent_item(agent);
        app.select_left_agent_item(terminal_items(&app)[0]);
        assert_eq!(app.selected_terminal_row(), Some(ids[2].clone()));
    }

    #[test]
    fn a_click_on_a_pill_shows_that_tab() {
        let (mut app, row) = app_with_a_terminal_row(2);
        let ids = tabs(&app, &row);
        draw(&mut app);
        let rect = pill(&app, &ids[1]);
        app.handle_mouse(at(MouseEventKind::Down(MouseButton::Left), rect));
        app.handle_mouse(at(MouseEventKind::Up(MouseButton::Left), rect));
        assert_eq!(app.selected_terminal_row(), Some(ids[1].clone()));
    }

    #[test]
    fn add_terminal_tab_adds_a_shell_to_the_selected_row_and_nowhere_else() {
        let (mut app, row) = app_with_a_terminal_row(1);
        let (other, _) = app
            .engine
            .create_standalone_terminal(24, 80)
            .expect("another row");
        let other_row = app.engine.terminal_row_id(&other).unwrap().to_string();
        app.rebuild_left_items();
        app.execute_command("add-terminal-tab").unwrap();
        let ids = tabs(&app, &row);
        assert_eq!(ids.len(), 2, "{}", status(&app));
        assert_eq!(tabs(&app, &other_row), vec![other], "the other row");
        assert_eq!(terminal_items(&app).len(), 2, "still two rows");
        assert_eq!(app.selected_terminal_row(), Some(ids[1].clone()));
    }

    #[test]
    fn the_new_tab_key_on_a_row_adds_a_shell_to_it() {
        let (mut app, row) = app_with_a_terminal_row(1);
        app.execute_command("new-agent-tab").unwrap();
        assert_eq!(tabs(&app, &row).len(), 2, "{}", status(&app));
        assert_eq!(app.engine.sessions.len(), 1);
    }

    #[test]
    fn a_full_row_refuses_another_tab_with_what_to_do() {
        let (mut app, row) = app_with_a_terminal_row(2);
        app.engine.config.ui.agent_tabs_max = 2;
        let name = app.engine.terminal_row_name(&row);
        app.execute_command("add-terminal-tab").unwrap();
        assert_eq!(tabs(&app, &row).len(), 2);
        let message = status(&app);
        assert!(
            message.starts_with(&format!("\"{name}\" already has the maximum of 2 tabs"))
                && message.contains("Close one of its tabs first"),
            "{message}"
        );
        let (_, _, status_text) = app
            .status
            .most_recent_tui_status()
            .expect("the refusal status");
        let prose = status_text
            .prose()
            .expect("the refusal must keep the engine's prose");
        let names: Vec<&str> = prose
            .segments()
            .iter()
            .filter_map(|segment| match segment {
                dux_core::prose::ProseSegment::Name { name, .. } => Some(name.as_str()),
                dux_core::prose::ProseSegment::Text(_) => None,
            })
            .collect();
        for expected in [name.as_str(), "agent_tabs_max", "[ui]", "config.toml"] {
            assert!(
                names.contains(&expected),
                "expected {expected:?} as a chip, got {names:?}"
            );
        }
    }

    #[test]
    fn add_terminal_tab_with_an_agent_selected_says_what_to_select() {
        let (mut app, _) = app_with_a_terminal_row(1);
        let agent = app
            .left_items()
            .iter()
            .position(|item| matches!(item, LeftItem::Session(_)))
            .expect("the agent's row");
        app.select_left_agent_item(agent);
        let before = app.engine.companion_terminals.len();
        app.execute_command("add-terminal-tab").unwrap();
        assert_eq!(app.engine.companion_terminals.len(), before);
        assert!(
            status(&app).contains("Select a project or standalone terminal"),
            "{}",
            status(&app)
        );
    }

    #[test]
    fn closing_the_shown_tab_asks_and_keeps_the_rows_other_tabs() {
        let (mut app, row) = app_with_a_terminal_row(3);
        let ids = tabs(&app, &row);
        app.execute_command("close-tab").unwrap();
        let screen = draw(&mut app);
        assert!(screen.contains("Close Terminal"), "{screen}");
        app.resolve_confirm_delete_terminal(ConfirmAnswer::Confirm);
        assert_eq!(tabs(&app, &row), vec![ids[1].clone(), ids[2].clone()]);
        assert_eq!(terminal_items(&app).len(), 1);
        assert_eq!(
            app.selected_terminal_row(),
            Some(ids[1].clone()),
            "the row stays selected and shows the tab beside the closed one"
        );
    }

    #[test]
    fn closing_the_last_tab_closes_the_row_once_its_shell_exits() {
        let (mut app, row) = app_with_a_terminal_row(1);
        app.execute_command("close-tab").unwrap();
        app.resolve_confirm_delete_terminal(ConfirmAnswer::Confirm);
        assert!(app.engine.terminal_row_is_closing(&row));
        assert_eq!(
            terminal_items(&app).len(),
            1,
            "the row stays while it closes"
        );
        reap_every_close(&mut app);
        assert_eq!(terminal_items(&app), Vec::<usize>::new());
    }

    /// Run the reaper until every closed terminal's shell is gone.
    fn reap_every_close(app: &mut App) {
        let deadline = Instant::now() + Duration::from_secs(10);
        while app
            .engine
            .terminating_ptys
            .iter()
            .any(|entry| entry.closing.is_some())
        {
            assert!(Instant::now() < deadline, "never reaped");
            app.drain_events();
            std::thread::sleep(Duration::from_millis(20));
        }
    }

    #[test]
    fn closing_the_whole_row_asks_once_and_says_how_many_tabs_close() {
        let (mut app, row) = app_with_a_terminal_row(3);
        app.execute_command("close-terminal-tabs").unwrap();
        let screen = draw(&mut app);
        assert!(screen.contains("Close Terminal Tabs"), "{screen}");
        assert!(screen.contains("Close all 3 tabs of"), "{screen}");
        assert!(screen.contains("Close 3 tabs"), "{screen}");
        assert!(!screen.contains("erminal row"), "{screen}");
        assert!(!screen.contains("Terminal Row"), "{screen}");
        app.resolve_confirm_delete_terminal(ConfirmAnswer::Cancel);
        assert_eq!(tabs(&app, &row).len(), 3, "Cancel closes nothing");

        app.execute_command("close-terminal-tabs").unwrap();
        app.resolve_confirm_delete_terminal(ConfirmAnswer::Confirm);
        assert!(app.engine.terminal_row_is_closing(&row));
        assert_eq!(
            terminal_items(&app).len(),
            1,
            "the row stays while it closes"
        );
        assert!(
            status(&app).contains("its other 2 tabs"),
            "{}",
            status(&app)
        );
    }

    #[test]
    fn a_closed_row_is_forgotten() {
        let (mut app, row) = app_with_a_terminal_row(2);
        app.handle_key(key(KeyCode::Right, KeyModifiers::CONTROL))
            .unwrap();
        assert!(app.terminal_row_shown.contains_key(&row));
        app.execute_command("close-terminal-tabs").unwrap();
        app.resolve_confirm_delete_terminal(ConfirmAnswer::Confirm);
        reap_every_close(&mut app);
        assert!(!app.terminal_row_shown.contains_key(&row));
    }

    #[test]
    fn the_delete_key_on_the_list_row_closes_the_whole_row() {
        let (mut app, _) = app_with_a_terminal_row(2);
        app.focus = FocusPane::Left;
        app.handle_key(key(KeyCode::Char('d'), KeyModifiers::CONTROL))
            .unwrap();
        let screen = draw(&mut app);
        assert!(screen.contains("Close all 2 tabs of"), "{screen}");
    }

    #[test]
    fn a_row_of_one_tab_closes_with_the_plain_terminal_dialog() {
        let (mut app, _) = app_with_a_terminal_row(1);
        app.execute_command("close-terminal-tabs").unwrap();
        assert!(matches!(
            app.prompt,
            PromptState::ConfirmDeleteTerminal { .. }
        ));
        let screen = draw(&mut app);
        assert!(!screen.contains("tabs of"), "{screen}");
        assert!(screen.contains("Close Terminal"), "{screen}");
        assert!(screen.contains("Close terminal"), "{screen}");
    }

    #[test]
    fn move_tab_right_and_left_reorder_a_rows_tabs() {
        let (mut app, row) = app_with_a_terminal_row(3);
        let ids = tabs(&app, &row);
        app.execute_command("move-tab-right").unwrap();
        assert_eq!(
            tabs(&app, &row),
            vec![ids[1].clone(), ids[0].clone(), ids[2].clone()]
        );
        assert!(status(&app).contains("place 2 of 3"), "{}", status(&app));
        assert_eq!(app.selected_terminal_row(), Some(ids[0].clone()));
        app.execute_command("move-tab-left").unwrap();
        assert_eq!(tabs(&app, &row), ids);
    }

    #[test]
    fn a_mouse_drag_reorders_a_rows_pills() {
        let (mut app, row) = app_with_a_terminal_row(2);
        let ids = tabs(&app, &row);
        draw(&mut app);
        let (from, to) = (pill(&app, &ids[0]), pill(&app, &ids[1]));
        app.handle_mouse(at(MouseEventKind::Down(MouseButton::Left), from));
        app.handle_mouse(at(MouseEventKind::Drag(MouseButton::Left), to));
        app.handle_mouse(at(MouseEventKind::Up(MouseButton::Left), to));
        assert_eq!(tabs(&app, &row), vec![ids[1].clone(), ids[0].clone()]);
        assert_eq!(terminal_items(&app).len(), 1, "the row stays one row");
    }

    fn draw_terminal(app: &mut App) -> Terminal<TestBackend> {
        let mut terminal = Terminal::new(TestBackend::new(140, 44)).expect("terminal");
        terminal.draw(|frame| app.render(frame)).expect("render");
        terminal
    }

    /// One rendered cell: its symbol, its foreground colour and its modifiers.
    type StripCell = (String, Color, Modifier);

    fn row_cells(terminal: &Terminal<TestBackend>, y: u16, width: u16) -> Vec<StripCell> {
        let buf = terminal.backend().buffer();
        (0..width)
            .map(|x| {
                let cell = &buf[(x, y)];
                (cell.symbol().to_string(), cell.fg, cell.modifier)
            })
            .collect()
    }

    /// A drag toward either end bars the blank column where the tab will land
    /// and changes no other cell of the row's strip.
    #[test]
    fn a_terminal_row_tab_drag_bars_the_landing_column() {
        for (source_idx, hover_idx, right) in [(0usize, 2usize, true), (2, 0, false)] {
            let (mut app, row) = app_with_a_terminal_row(3);
            let ids = tabs(&app, &row);
            draw_terminal(&mut app);
            let from = pill(&app, &ids[source_idx]);
            let to = pill(&app, &ids[hover_idx]);
            let y = from.y;

            app.handle_mouse(at(MouseEventKind::Down(MouseButton::Left), from));
            let terminal = draw_terminal(&mut app);
            let before = row_cells(&terminal, y, 140);

            app.handle_mouse(at(MouseEventKind::Drag(MouseButton::Left), to));
            let terminal = draw_terminal(&mut app);
            let after = row_cells(&terminal, y, 140);
            let hovered = pill(&app, &ids[hover_idx]);
            let bar_x = if right {
                hovered.x + hovered.width
            } else {
                hovered.x - 1
            };

            assert_eq!(after[usize::from(bar_x)].0, "│");
            assert_eq!(after[usize::from(bar_x)].1, app.theme.border_focused);
            let changed: Vec<usize> = (0..140).filter(|x| before[*x] != after[*x]).collect();
            assert_eq!(
                changed,
                vec![usize::from(bar_x)],
                "only the landing bar may change"
            );
        }
    }

    #[test]
    fn the_list_orders_rows_by_the_rows_own_place() {
        let (mut app, first_row) = app_with_a_terminal_row(1);
        let (second, _) = app
            .engine
            .create_standalone_terminal(24, 80)
            .expect("another row");
        let second_row = app.engine.terminal_row_id(&second).unwrap().to_string();
        app.engine.set_agent_sort("manual");
        // The rows swap places while their terminals keep theirs.
        app.engine
            .terminal_rows
            .get_mut(&first_row)
            .unwrap()
            .sort_order = 9;
        app.engine
            .terminal_rows
            .get_mut(&second_row)
            .unwrap()
            .sort_order = 0;
        app.rebuild_left_items();
        let first_item = terminal_items(&app)[0];
        app.select_left_agent_item(first_item);
        assert_eq!(app.selected_terminal_row(), Some(second));
    }

    #[test]
    fn the_cursor_stays_on_the_row_when_its_first_tab_closes() {
        let (mut app, row) = app_with_a_terminal_row(2);
        let ids = tabs(&app, &row);
        app.execute_command("close-tab").unwrap();
        app.resolve_confirm_delete_terminal(ConfirmAnswer::Confirm);
        assert_eq!(app.selected_terminal_row(), Some(ids[1].clone()));
        app.rebuild_left_items();
        assert_eq!(app.selected_terminal_row(), Some(ids[1].clone()));
    }

    #[test]
    fn a_tab_a_browser_adds_shows_in_the_rows_strip() {
        let (mut app, row) = app_with_a_terminal_row(1);
        draw(&mut app);
        assert_eq!(app.mouse_layout.dock_pills, Vec::new(), "one tab, no strip");
        app.engine
            .create_terminal_row_tab(&row, 24, 80)
            .expect("a tab from elsewhere");
        draw(&mut app);
        assert_eq!(app.mouse_layout.dock_pills.len(), 2);
        assert_eq!(terminal_items(&app).len(), 1);
    }

    /// A browser drives a two-tab row through its first tab. Adding or moving
    /// a tab from here is refused with who drives it, whichever tab shows,
    /// and the card covers whichever tab shows.
    #[test]
    fn a_row_another_device_drives_refuses_new_and_moved_tabs_whichever_tab_shows() {
        let (mut app, _recorded, seat) =
            crate::app::pty_ownership::tests::app_with_a_live_pty_running("sleep 5");
        app.engine.config.terminal.command = "cat".to_string();
        app.engine.config.terminal.args = Vec::new();
        let (first, _) = app
            .engine
            .create_standalone_terminal(24, 80)
            .expect("standalone");
        let row = app.engine.terminal_row_id(&first).unwrap().to_string();
        app.engine
            .create_terminal_row_tab(&row, 24, 80)
            .expect("a second tab");
        app.rebuild_left_items();
        app.reselect_left_terminal(&first);
        let browser = seat.owners.next_conn_id();
        seat.owners.join_row(&first, app.engine.pty_row(&first));
        seat.owners
            .claim(&first, browser)
            .expect("the browser drives the row");
        let ids = tabs(&app, &row);
        for shown in &ids {
            app.show_dock_terminal(shown);
            let _ = crate::app::pty_ownership::tests::render_rows(&mut app, 160, 40);
            assert!(app.card_covers_center(), "the card covers {shown}");

            app.execute_command("add-terminal-tab").unwrap();
            assert_eq!(tabs(&app, &row), ids, "no tab was added");
            let message = status(&app);
            assert!(message.contains("so nothing changed"), "{message}");
            assert_eq!(named(&app), vec![app.engine.terminal_row_name(&row)]);

            app.execute_command("move-tab-right").unwrap();
            assert_eq!(tabs(&app, &row), ids, "no tab moved");
        }
    }

    /// Ends the shell of `terminal_id` the way Ctrl-D at its prompt does, and
    /// waits until this window has seen it go.
    fn exit_shell(app: &mut App, terminal_id: &str) {
        app.engine.companion_terminals[terminal_id]
            .client
            .write_bytes(&[0x04])
            .expect("write to the shell");
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(8);
        while app.engine.companion_terminals.contains_key(terminal_id) {
            assert!(
                std::time::Instant::now() < deadline,
                "the shell never exited"
            );
            std::thread::sleep(std::time::Duration::from_millis(20));
            app.drain_events();
        }
    }

    /// A browser tab, from a browser of its own called `connection`, with
    /// terminal `terminal_id` open.
    fn watch_terminal(app: &App, connection: &str, terminal_id: &str) {
        use dux_core::attachments::{ConnectionFacts, Surface, Target, TargetKind};
        app.engine.attachments.register(
            connection,
            ConnectionFacts {
                surface: Surface::Browser,
                device: Some("Firefox".to_string()),
                address: Some("10.0.0.7".parse().unwrap()),
                verified: false,
                events: true,
                browser: None,
            },
            None,
        );
        app.engine
            .attachments
            .attach(
                connection,
                Target {
                    kind: TargetKind::Terminal,
                    id: terminal_id.to_string(),
                    agent: None,
                },
                None,
                None,
            )
            .unwrap();
    }

    /// The names the newest status line sentence carries as names.
    fn named(app: &App) -> Vec<String> {
        app.status
            .snapshot()
            .into_iter()
            .next()
            .and_then(|status| status.segments)
            .unwrap_or_default()
            .into_iter()
            .filter_map(|segment| match segment {
                dux_core::prose::ProseSegment::Name { name, .. } => Some(name),
                dux_core::prose::ProseSegment::Text(_) => None,
            })
            .collect()
    }

    /// A question too long for one row wraps with the row's name at the start
    /// of the next row, and that row starts one column in, as the first does,
    /// so the name is not drawn against the dialog's border.
    #[test]
    fn a_wrapped_question_keeps_its_left_padding_on_the_next_row() {
        let (mut app, row) = app_with_a_terminal_row(3);
        let first = tabs(&app, &row)[0].clone();
        app.engine
            .companion_terminals
            .get_mut(&first)
            .expect("the first tab")
            .label = "a-terminal-with-a-name-long-enough-to-wrap".to_string();
        app.execute_command("close-terminal-tabs").unwrap();
        let mut terminal = Terminal::new(TestBackend::new(140, 44)).expect("terminal");
        terminal.draw(|frame| app.render(frame)).expect("render");
        let buffer = terminal.backend().buffer();
        let rows: Vec<Vec<&str>> = (0..buffer.area.height)
            .map(|y| {
                (0..buffer.area.width)
                    .map(|x| buffer[(x, y)].symbol())
                    .collect()
            })
            .collect();
        let (y, question_at) = rows
            .iter()
            .enumerate()
            .find_map(|(y, row)| {
                let text = row.concat();
                text.find("Close all 3 tabs of")
                    .map(|byte| (y, text[..byte].chars().count()))
            })
            .expect("the question is drawn");
        let border = question_at - 2;
        assert_eq!(rows[y][border], "│", "the dialog's left border");
        let next = u16::try_from(y + 1).unwrap();
        let first = u16::try_from(y).unwrap();
        let pad = u16::try_from(border + 1).unwrap();
        assert!(
            rows[y + 1]
                .concat()
                .contains("a-terminal-with-a-name-long-enough-to-wrap"),
            "the name wrapped to the next row: {}",
            rows[y + 1].concat()
        );
        assert_eq!(
            buffer[(pad, next)].style(),
            buffer[(pad, first)].style(),
            "the next row starts with the same padding as the first: {}",
            rows[y + 1].concat()
        );
    }

    #[test]
    fn a_rows_browser_count_counts_every_browser_with_any_of_its_tabs_open() {
        let (mut app, row) = app_with_a_terminal_row(2);
        let ids = tabs(&app, &row);
        watch_terminal(&app, "laptop", &ids[0]);
        watch_terminal(&app, "phone", &ids[1]);
        let screen = draw(&mut app);
        assert!(screen.contains("2 browsers"), "{screen}");
    }

    /// The dialog does what it said when it opened, so a tab leaving the row
    /// closes it rather than changing what its confirm does.
    #[test]
    fn the_close_row_dialog_closes_when_a_tab_leaves_the_row() {
        let (mut app, row) = app_with_a_terminal_row(3);
        let ids = tabs(&app, &row);
        app.focus = FocusPane::Left;
        app.execute_command("close-terminal-tabs").unwrap();
        assert!(draw(&mut app).contains("Close all 3 tabs of"));

        exit_shell(&mut app, &ids[0]);
        draw(&mut app);

        assert!(
            matches!(app.prompt, PromptState::None),
            "the dialog closes once the row changed"
        );
        assert_eq!(tabs(&app, &row).len(), 2, "nothing else was closed");
    }

    /// The screen with each run of spaces cut to one, since a name chip is
    /// drawn with a space of padding on each side.
    fn squash(screen: &str) -> String {
        screen
            .split(' ')
            .filter(|part| !part.is_empty())
            .collect::<Vec<_>>()
            .join(" ")
    }

    #[test]
    fn the_close_row_dialog_names_what_runs_in_each_tab_now() {
        let (mut app, row) = app_with_a_terminal_row(3);
        let ids = tabs(&app, &row);
        let label = |app: &App, id: &str| app.engine.companion_terminals[id].label.clone();
        let (second, third) = (label(&app, &ids[1]), label(&app, &ids[2]));
        let vim = format!("vim is running in {second} and will be killed.");
        let top = format!("top is running in {third} and will be killed.");
        app.engine
            .companion_terminals
            .get_mut(&ids[1])
            .expect("the second tab")
            .foreground_cmd = Some("vim".to_string());
        app.engine
            .companion_terminals
            .get_mut(&ids[2])
            .expect("the third tab")
            .foreground_cmd = Some("top".to_string());
        app.focus = FocusPane::Left;
        app.execute_command("close-terminal-tabs").unwrap();
        let screen = squash(&draw(&mut app));
        assert!(screen.contains(&vim), "{screen}");
        assert!(screen.contains(&top), "{screen}");
        assert_eq!(screen.matches("will be killed").count(), 2, "{screen}");

        app.engine
            .companion_terminals
            .get_mut(&ids[1])
            .expect("the second tab")
            .foreground_cmd = None;
        let screen = squash(&draw(&mut app));
        assert!(screen.contains("Close all 3 tabs of"), "{screen}");
        assert!(!screen.contains(&vim), "{screen}");
        assert!(screen.contains(&top), "{screen}");

        app.engine
            .companion_terminals
            .get_mut(&ids[2])
            .expect("the third tab")
            .foreground_cmd = None;
        let screen = squash(&draw(&mut app));
        assert!(!screen.contains("will be killed"), "{screen}");
    }

    #[test]
    fn the_close_terminal_dialog_names_what_runs_in_it_now() {
        let (mut app, row) = app_with_a_terminal_row(1);
        let id = tabs(&app, &row)[0].clone();
        let warning = "vim is running in this terminal and will be killed.";
        app.execute_command("close-tab").unwrap();
        assert!(matches!(
            app.prompt,
            PromptState::ConfirmDeleteTerminal {
                whole_row: None,
                ..
            }
        ));
        assert!(!squash(&draw(&mut app)).contains("will be killed"));

        app.engine
            .companion_terminals
            .get_mut(&id)
            .unwrap()
            .foreground_cmd = Some("vim".to_string());
        let screen = squash(&draw(&mut app));
        assert!(screen.contains(warning), "{screen}");

        app.engine
            .companion_terminals
            .get_mut(&id)
            .unwrap()
            .foreground_cmd = None;
        let screen = squash(&draw(&mut app));
        assert!(!screen.contains("will be killed"), "{screen}");
    }

    #[test]
    fn a_long_command_in_the_close_terminal_warning_wraps_inside_the_dialog() {
        let (mut app, row) = app_with_a_terminal_row(1);
        let id = tabs(&app, &row)[0].clone();
        let command =
            "a-command-with-a-name-long-enough-to-wrap-inside-the-dialog-body-of-this-warning";
        app.engine
            .companion_terminals
            .get_mut(&id)
            .unwrap()
            .foreground_cmd = Some(command.to_string());
        app.execute_command("close-tab").unwrap();
        let screen = draw(&mut app);
        let spilled = screen
            .lines()
            .find(|line| line.contains("will be killed."))
            .unwrap_or_else(|| panic!("the warning is drawn:\n{screen}"));
        assert!(
            screen.contains("is running in this"),
            "the warning's tail is not cut: {screen}"
        );
        assert!(
            !spilled.contains(command),
            "the long name did not fit on the warning's last row: {spilled}"
        );
    }

    #[test]
    fn a_running_terminal_row_shown_without_focus_says_it_is_running() {
        let (mut app, _) = app_with_a_terminal_row(1);
        app.focus = FocusPane::Left;
        let screen = draw(&mut app);
        let focus_key = app
            .bindings
            .label_for(crate::keybindings::Action::FocusAgent);
        let hint = screen
            .lines()
            .find(|line| line.contains("Terminal is running."))
            .unwrap_or_else(|| panic!("no running hint in:\n{screen}"));
        assert!(
            hint.contains(&focus_key) && hint.contains("focus and type"),
            "{hint}"
        );
        assert!(!screen.contains("not launched"), "{screen}");
        assert!(!screen.contains("Companion terminal"), "{screen}");
    }

    #[test]
    fn the_close_terminal_dialog_closes_when_its_terminal_exits() {
        let (mut app, row) = app_with_a_terminal_row(2);
        let ids = tabs(&app, &row);
        app.execute_command("close-tab").unwrap();
        assert!(matches!(
            app.prompt,
            PromptState::ConfirmDeleteTerminal { .. }
        ));
        exit_shell(&mut app, &ids[0]);
        draw(&mut app);
        assert!(matches!(app.prompt, PromptState::None));
        assert_eq!(
            tabs(&app, &row),
            vec![ids[1].clone()],
            "nothing else closed"
        );
    }

    #[test]
    fn the_shown_first_tab_exiting_lands_on_the_tab_beside_it() {
        let (mut app, row) = app_with_a_terminal_row(3);
        let ids = tabs(&app, &row);
        draw(&mut app);
        exit_shell(&mut app, &ids[0]);
        assert_eq!(app.selected_terminal_row(), Some(ids[1].clone()));
        assert_eq!(app.active_terminal_id, Some(ids[1].clone()));
        assert_eq!(
            app.terminal_row_shown.get(&row),
            Some(&ids[1]),
            "the row remembers the tab it landed on"
        );
        assert_eq!(terminal_items(&app).len(), 1);
    }

    #[test]
    fn the_last_tab_exiting_leaves_the_row() {
        let (mut app, _) = app_with_a_terminal_row(1);
        let shown = app.selected_terminal_row().expect("the row's tab");
        draw(&mut app);
        exit_shell(&mut app, &shown);
        assert_eq!(terminal_items(&app), Vec::<usize>::new());
        assert_eq!(app.selected_terminal_row(), None);
        assert_ne!(app.active_terminal_id, Some(shown));
    }

    #[test]
    fn the_delete_hint_on_a_row_of_several_tabs_says_it_closes_the_row() {
        let (mut app, _) = app_with_a_terminal_row(2);
        app.focus = FocusPane::Left;
        let hints = app.footer_hints_for(crate::keybindings::HintContext::LeftTerminal);
        let key = app
            .bindings
            .label_for(crate::keybindings::Action::DeleteSession);
        let said = hints.iter().find(|(k, _)| *k == key).map(|(_, d)| *d);
        assert_eq!(said, Some("Close tabs"), "{hints:?}");

        let (mut app, _) = app_with_a_terminal_row(1);
        app.focus = FocusPane::Left;
        let hints = app.footer_hints_for(crate::keybindings::HintContext::LeftTerminal);
        let said = hints.iter().find(|(k, _)| *k == key).map(|(_, d)| *d);
        assert_eq!(said, Some("Close"), "a row of one tab is one terminal");
    }

    #[test]
    fn the_rows_sentences_carry_command_and_row_names_as_names() {
        let (mut app, _) = app_with_a_terminal_row(1);
        let agent = app
            .left_items()
            .iter()
            .position(|item| matches!(item, LeftItem::Session(_)))
            .expect("the agent's row");
        app.select_left_agent_item(agent);
        app.execute_command("add-terminal-tab").unwrap();
        assert_eq!(
            named(&app),
            vec!["add-terminal-tab", "new-terminal-for-agent"]
        );
        app.execute_command("close-terminal-tabs").unwrap();
        assert_eq!(named(&app), vec!["close-terminal-tabs"]);

        let (mut app, _) = app_with_a_terminal_row(2);
        app.execute_command("make-first-tab").unwrap();
        assert_eq!(named(&app), vec!["move-tab-left"]);
    }

    /// A browser takes the row over while this window has a pill picked up:
    /// the drag is dropped then, as an agent's strip drag is.
    #[test]
    fn a_strip_drag_is_dropped_when_the_card_comes_up_over_the_row() {
        let (mut app, _recorded, seat) =
            crate::app::pty_ownership::tests::app_with_a_live_pty_running("sleep 5");
        app.engine.config.terminal.command = "cat".to_string();
        app.engine.config.terminal.args = Vec::new();
        let (first, _) = app
            .engine
            .create_standalone_terminal(24, 80)
            .expect("standalone");
        let row = app.engine.terminal_row_id(&first).unwrap().to_string();
        app.engine
            .create_terminal_row_tab(&row, 24, 80)
            .expect("a second tab");
        app.rebuild_left_items();
        app.reselect_left_terminal(&first);
        app.focus = FocusPane::Center;
        seat.owners.join_row(&first, app.engine.pty_row(&first));
        seat.owners
            .claim(&first, seat.conn_id)
            .expect("this window drives the row");
        let _ = crate::app::pty_ownership::tests::render_rows(&mut app, 160, 40);
        assert!(!app.card_covers_center(), "this window drives");
        let ids = tabs(&app, &row);
        let rect = pill(&app, &ids[0]);
        app.handle_mouse(at(MouseEventKind::Down(MouseButton::Left), rect));
        assert!(app.tab_drag.is_some(), "the pill was picked up");

        let browser = seat.owners.next_conn_id();
        seat.owners.claim_for_resize(
            &first,
            browser,
            dux_core::pty_owners::ResizeIntent::TakeOver {
                expected_owner: None,
            },
            Some("Firefox"),
            |_| {},
        );
        let _ = crate::app::pty_ownership::tests::render_rows(&mut app, 160, 40);
        assert!(app.card_covers_center(), "the browser drives now");
        assert!(app.tab_drag.is_none(), "the drag was dropped");
    }

    fn pill(app: &App, id: &str) -> Rect {
        app.mouse_layout
            .dock_pills
            .iter()
            .find(|(pill, _)| pill == id)
            .map(|(_, rect)| *rect)
            .expect("the pill is drawn")
    }

    fn at(kind: MouseEventKind, rect: Rect) -> MouseEvent {
        MouseEvent {
            kind,
            column: rect.x + 2,
            row: rect.y,
            modifiers: KeyModifiers::NONE,
        }
    }
}
