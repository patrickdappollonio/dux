//! Terminals and agent tabs a person closed whose program has not exited yet:
//! where the list and the strips draw them, the card the pane shows in their
//! place, the force-stop the close binding asks for, and the rebuild once the
//! reaper takes them.

use std::collections::HashSet;

use ratatui::Frame;
use ratatui::layout::Rect;
use ratatui::style::Style;
use ratatui::text::{Line, Span};

use super::components::{CardContent, Hint, PaneCardBlock, pane_hint_line_after};
use super::{App, CenterPart, ConfirmFocus, FocusPane, PromptState};
use crate::keybindings::{Action, BindingScope};
use dux_core::engine::{ClosingShell, OnClosing};
use dux_core::ids::{SessionIdRef, TabId};
use dux_core::model::TerminalOwner;
use dux_core::prose::Prose;

/// How a person is told to force-stop a closing terminal or tab.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum ForceStopRoute {
    /// Pressing this key asks to force-stop it.
    Key(String),
    /// Running `close-tab` asks to force-stop it.
    Command,
    /// `close-tab` asks to force-stop it once the focus is on it.
    CommandOnceFocused,
}

impl App {
    /// Whether `id` is a terminal or tab a person closed whose program has not
    /// exited yet.
    pub(crate) fn is_closing(&self, id: &str) -> bool {
        self.engine.closing_state(id).is_some()
    }

    /// Whether `id` is a terminal a list row or a strip draws: one that runs,
    /// or one a person closed whose shell has not exited yet.
    pub(crate) fn is_drawn_terminal(&self, id: &str) -> bool {
        self.engine.companion_terminals.contains_key(id) || self.is_closing(id)
    }

    /// `session_id`'s dock as its strip draws it: the terminals that run and
    /// the ones closing, in dock order.
    pub(crate) fn dock_strip_ids(&self, session_id: &str) -> Vec<String> {
        let live = self.dock_terminal_ids(session_id);
        let mut ids: Vec<(u64, String)> = live
            .into_iter()
            .map(|id| {
                let order = self
                    .engine
                    .companion_terminals
                    .get(&id)
                    .map_or(0, |terminal| terminal.sort_order);
                (order, id)
            })
            .collect();
        ids.extend(
            self.engine
                .closing_terminals()
                .into_iter()
                .filter(|(_, terminal)| match &terminal.owner {
                    TerminalOwner::Session(owner) => owner == session_id,
                    TerminalOwner::Project(_) | TerminalOwner::Standalone => false,
                })
                .map(|(id, terminal)| (terminal.sort_order, id.to_string())),
        );
        ids.sort_by_key(|(order, _)| *order);
        ids.into_iter().map(|(_, id)| id).collect()
    }

    /// `session_id`'s tabs as its strip draws them: its tabs and the ones
    /// closing, each closing one in the place it was closed from.
    pub(crate) fn strip_tab_ids(&self, session_id: &str) -> Vec<String> {
        self.engine
            .strip_tab_ids(SessionIdRef::new(session_id))
            .into_iter()
            .map(TabId::into_string)
            .collect()
    }

    /// Say that closing `id` is already closing, and what closing it again
    /// does, when anything but its force-stop was asked of it; true when it
    /// is closing.
    pub(crate) fn refused_as_closing(&mut self, id: &str) -> bool {
        let Some(status) = self.engine.already_closing_status(id) else {
            return false;
        };
        self.apply_reaction(dux_core::engine::EventReaction::Status(status));
        true
    }

    /// [`Self::refused_as_closing`] for the selected agent's tab on screen.
    pub(crate) fn refused_as_closing_tab(&mut self) -> bool {
        self.part_closing_id(CenterPart::Main)
            .is_some_and(|id| self.refused_as_closing(&id))
    }

    /// [`Self::refused_as_closing`] for the terminal the dock or a terminal
    /// row shows.
    pub(crate) fn refused_as_closing_terminal(&mut self) -> bool {
        self.focused_terminal_to_close()
            .is_some_and(|id| self.refused_as_closing(&id))
    }

    /// The closing terminal or tab `part` shows, when it shows one.
    pub(crate) fn part_closing_id(&self, part: CenterPart) -> Option<String> {
        let id = match part {
            CenterPart::Main => {
                let session_id = self.selected_session()?.id.clone();
                self.focused_tab_id(&session_id)
            }
            CenterPart::Dock => self.active_terminal_id.clone()?,
        };
        self.is_closing(&id).then_some(id)
    }

    /// Whether closing terminal `id` passes a live sidebar query, by what a
    /// live terminal is matched by: its label, its foreground program as it
    /// was closed, its owner and its project.
    pub(crate) fn closing_terminal_matches_filter(&self, id: &str, query: &str) -> bool {
        match self.engine.closing_state(id) {
            Some(ClosingShell::Terminal(terminal)) => dux_core::agent_search::matches_terminal(
                &terminal.label,
                terminal.foreground_cmd.as_deref(),
                &self.closing_owner_label(id, &terminal.owner),
                &self.owner_project_name(&terminal.owner),
                query,
            ),
            Some(ClosingShell::Tab(_)) | None => false,
        }
    }

    /// The owner a closing terminal's list row names, as a live one's does.
    pub(crate) fn closing_owner_label(&self, id: &str, owner: &TerminalOwner) -> String {
        let spawn_dir = self
            .engine
            .closing_spawn_dir(id)
            .unwrap_or_else(|| std::path::Path::new(""));
        self.owner_label(owner, spawn_dir)
    }

    /// The label closing terminal or tab `id` goes by.
    pub(crate) fn closing_label(&self, id: &str) -> Option<String> {
        self.engine.closing_prose_parts(id).map(|(_, label)| label)
    }

    /// How the card shown for closing `id` tells a person to force-stop it,
    /// with the focus as it is: a key only when pressing it asks to force-stop
    /// this very thing, else the command.
    pub(crate) fn force_stop_route(&self, id: &str) -> ForceStopRoute {
        let keys: &[Action] = match self.engine.closing_state(id) {
            Some(ClosingShell::Terminal(_)) => &[Action::DeleteSession],
            Some(ClosingShell::Tab(_)) | None => &[],
        };
        if let Some(key) = keys
            .iter()
            .filter(|action| self.key_force_stops(**action, id))
            .map(|action| self.bindings.label_for(*action))
            .find(|label| !label.is_empty())
        {
            return ForceStopRoute::Key(key);
        }
        if self.close_tab_command_reaches(id) {
            ForceStopRoute::Command
        } else {
            ForceStopRoute::CommandOnceFocused
        }
    }

    /// Whether pressing `action`'s key now opens the force-stop of closing
    /// `id` itself, and not of its whole row, another tab, or its agent.
    fn key_force_stops(&self, action: Action, id: &str) -> bool {
        let scope = match self.focus {
            FocusPane::Left => BindingScope::Left,
            FocusPane::Center => BindingScope::Center,
            FocusPane::Files => return false,
        };
        if !self.bindings.binds_in(action, scope) {
            return false;
        }
        match (action, self.focus) {
            // On a terminal row the list's delete closes the whole row.
            (Action::DeleteSession, FocusPane::Left) => {
                self.selected_row_first_tab().is_some()
                    && self.selected_terminal_row_tabs() == [id.to_string()]
            }
            (Action::DeleteSession, FocusPane::Center) => {
                self.focused_terminal_to_close().as_deref() == Some(id)
            }
            _ => false,
        }
    }

    /// Whether running `close-tab` would act on closing `id` with the focus as
    /// it is.
    fn close_tab_command_reaches(&self, id: &str) -> bool {
        if self.dock_has_focus() || self.selected_row_first_tab().is_some() {
            return self.focused_terminal_to_close().as_deref() == Some(id);
        }
        matches!(self.engine.closing_state(id), Some(ClosingShell::Tab(_)))
            && self
                .selected_session()
                .is_some_and(|session| self.focused_tab_id(&session.id) == id)
    }

    /// The card a pane shows in place of closing terminal or tab `id`: that it
    /// is closing, and that closing it again force-stops it.
    pub(super) fn render_closing_card(&mut self, frame: &mut Frame<'_>, area: Rect, id: &str) {
        const RANK_AGAIN: u16 = 1;
        const RANK_CLOSING: u16 = 0;
        self.welcome_logo.visible = false;
        let Some((kind, label)) = self.engine.closing_prose_parts(id) else {
            return;
        };
        let closing = dux_core::closing_prose::closing_prose(kind, &label);
        let again = match self.force_stop_route(id) {
            ForceStopRoute::Key(key) => CardContent::KeyHint {
                before: "Press ".to_string(),
                key,
                after: " to force-stop it now.".to_string(),
            },
            ForceStopRoute::Command => CardContent::Sentence(
                Prose::new()
                    .text("Run ")
                    .name("close-tab")
                    .text(" again to force-stop it now."),
            ),
            ForceStopRoute::CommandOnceFocused => CardContent::Sentence(
                Prose::new()
                    .text("Move the focus to it, then run ")
                    .name("close-tab")
                    .text(" to force-stop it now."),
            ),
        };
        let blocks = [
            PaneCardBlock::new(RANK_CLOSING, CardContent::Sentence(closing)),
            PaneCardBlock::new(RANK_AGAIN, again),
        ];
        self.render_pane_card(frame, area, " Closing ", 46, &blocks);
    }

    /// The hint bar under a closing thing's card.
    pub(super) fn closing_hint_line(&self, id: &str, width: u16) -> Line<'static> {
        let lead = Span::styled("Closing.", Style::default().fg(self.theme.session_detached));
        let hints = match self.force_stop_route(id) {
            ForceStopRoute::Key(key) => vec![Hint::key(key, "force-stop").pinned()],
            ForceStopRoute::Command | ForceStopRoute::CommandOnceFocused => Vec::new(),
        };
        pane_hint_line_after(&self.theme, lead, &hints, width)
    }

    /// Ask to force-stop closing terminal `terminal_id`.
    pub(crate) fn confirm_force_stop_terminal(&mut self, terminal_id: &str) {
        let Some(label) = self.closing_label(terminal_id) else {
            return;
        };
        self.prompt = PromptState::ConfirmDeleteTerminal {
            attached: Vec::new(),
            terminal_id: terminal_id.to_string(),
            terminal_label: label,
            foreground_cmd: None,
            focus: ConfirmFocus::Cancel,
            whole_row: None,
            on_closing: OnClosing::ForceStop,
        };
    }

    /// Ask to force-stop closing tab `tab_id` of agent `session_id`.
    pub(crate) fn confirm_force_stop_tab(&mut self, session_id: &str, tab_id: &str) {
        let Some(label) = self.closing_label(tab_id) else {
            return;
        };
        self.prompt = PromptState::ConfirmCloseTab {
            attached: Vec::new(),
            session_id: session_id.to_string(),
            tab_id: tab_id.to_string(),
            provider_label: label,
            promoted_label: None,
            on_close: dux_core::conversation::ConversationOnClose::CliHistoryOnly,
            focus: ConfirmFocus::Cancel,
            on_closing: OnClosing::ForceStop,
        };
    }

    /// Close closing tab `tab_id` of agent `session_id` again: `ForceStop`, which
    /// the force dialog confirmed, force-stops its program, and `Leave` says it
    /// is already closing.
    pub(crate) fn close_closing_tab(&mut self, session_id: &str, tab_id: &str, on: OnClosing) {
        let Some(sent) = self.row_close_closing_tab(session_id, tab_id, on) else {
            return;
        };
        match sent {
            Ok(outcome) => {
                if let Some(status) = outcome.status {
                    self.apply_reaction(dux_core::engine::EventReaction::Status(
                        status.into_update(),
                    ));
                }
            }
            Err(error) => self.set_engine_error(&error),
        }
    }

    /// Every terminal and tab closing now, for [`Self::after_closing_left`].
    pub(crate) fn closing_ids(&self) -> HashSet<String> {
        self.engine
            .terminating_ptys
            .iter()
            .filter(|entry| entry.closing.is_some())
            .map(|entry| entry.id.clone())
            .collect()
    }

    /// Bring the list and the strips in step after the reaper took closing
    /// things that were in `before`: a cursor on a row that left lands on the
    /// row that took its place, and a pane that showed one shows a neighbour.
    pub(crate) fn after_closing_left(&mut self, before: &HashSet<String>) {
        let now = self.closing_ids();
        let gone: Vec<&String> = before.iter().filter(|id| !now.contains(*id)).collect();
        if gone.is_empty() {
            return;
        }
        self.mark_frame_dirty();
        let index = self.selected_left;
        // Read off the list as last built: the row's first tab has left the engine.
        let on_a_gone_row = match self.left_items().get(index) {
            Some(super::LeftItem::Terminal(row)) => self
                .left_terminals
                .get(*row)
                .is_some_and(|first| gone.contains(&first)),
            _ => false,
        };
        let shown_went = self
            .active_terminal_id
            .as_ref()
            .is_some_and(|id| gone.contains(&id));
        self.rebuild_left_items();
        if on_a_gone_row && self.left_list.cursor_parked {
            self.left_list.cursor_parked = false;
            self.selected_left = index;
            self.ensure_selectable_left_item();
        }
        if shown_went && let Some(id) = self.active_terminal_id.clone() {
            self.land_beside_a_closed_terminal(&id);
        }
        self.reconcile_center_target();
    }
}

#[cfg(test)]
mod tests {
    use crate::app::test_support::{
        bindings_with_overrides, default_bindings, insert_extra_tab, spawn_test_provider, test_app,
    };
    use crate::app::{App, CenterMode, ConfirmAnswer, FocusPane, LeftItem, PromptState};
    use crate::keybindings::Action;
    use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
    use dux_core::ids::{TabId, TabIdRef};
    use dux_core::statusline::StatusTone;
    use ratatui::Terminal;
    use ratatui::backend::TestBackend;
    use std::time::{Duration, Instant};

    /// A standalone terminal row of `tabs` shells running `cat`, selected, with
    /// focus on the center pane.
    fn row_app(tabs: usize) -> (App, String) {
        row_app_with(default_bindings(), tabs)
    }

    fn row_app_with(bindings: crate::keybindings::RuntimeBindings, tabs: usize) -> (App, String) {
        row_app_running(bindings, tabs, &["cat"])
    }

    /// A shell that ignores the signals a close sends, so it stays closing
    /// until it is force-stopped; it prints once it ignores them.
    const STUBBORN: &str = "trap '' TERM HUP INT; echo ready; while :; do sleep 1; done";

    /// [`row_app`] whose shells ignore a close's signals.
    fn stubborn_row_app(tabs: usize) -> (App, String) {
        let (app, row) = row_app_running(default_bindings(), tabs, &["sh", "-c", STUBBORN]);
        for tab in &app.engine.terminal_rows.get(&row).expect("the row").tabs {
            wait_for_output(&app.engine.companion_terminals[tab].client);
        }
        (app, row)
    }

    /// Wait for a program to print, which a stubborn one does once it ignores
    /// the signals, so a close cannot overtake its trap.
    fn wait_for_output(client: &dux_core::pty::PtyClient) {
        let deadline = Instant::now() + Duration::from_secs(5);
        while !client.has_output() {
            assert!(Instant::now() < deadline, "the program never printed");
            std::thread::sleep(Duration::from_millis(10));
        }
    }

    fn row_app_running(
        bindings: crate::keybindings::RuntimeBindings,
        tabs: usize,
        command: &[&str],
    ) -> (App, String) {
        let mut app = test_app(bindings);
        app.engine.config.terminal.command = command[0].to_string();
        app.engine.config.terminal.args = command[1..].iter().map(ToString::to_string).collect();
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

    /// The test agent running, with `terminals` terminals running `cat` in its
    /// dock, selected, with focus on the center pane.
    fn dock_app(terminals: usize) -> App {
        dock_app_running(terminals, &["cat"])
    }

    /// [`dock_app`] whose shells ignore a close's signals.
    fn stubborn_dock_app(terminals: usize) -> App {
        let app = dock_app_running(terminals, &["sh", "-c", STUBBORN]);
        for terminal in app.engine.companion_terminals.values() {
            wait_for_output(&terminal.client);
        }
        app
    }

    fn dock_app_running(terminals: usize, command: &[&str]) -> App {
        let mut app = test_app(default_bindings());
        app.engine.config.terminal.command = command[0].to_string();
        app.engine.config.terminal.args = command[1..].iter().map(ToString::to_string).collect();
        let session_id = app.engine.sessions[0].id.clone();
        let slot = app.engine.sessions[0].slot_tab_id().as_str().to_string();
        let worktree = std::env::temp_dir();
        app.engine
            .providers
            .insert(TabId::new(slot), spawn_test_provider(&worktree));
        for _ in 0..terminals {
            app.engine
                .create_companion_terminal(&session_id, 24, 80)
                .expect("companion terminal");
        }
        app.rebuild_left_items();
        app.selected_left = agent_item(&app);
        app.center_mode = CenterMode::Agent;
        app.focus = FocusPane::Center;
        app.reconcile_center_target();
        app
    }

    /// The test agent with its first tab and a second tab, `tab-1`, both
    /// running, `tab-1` on screen.
    fn tab_app() -> (App, String) {
        tab_app_with(default_bindings())
    }

    fn tab_app_with(bindings: crate::keybindings::RuntimeBindings) -> (App, String) {
        let mut app = test_app(bindings);
        let session_id = app.engine.sessions[0].id.clone();
        let slot = app.engine.sessions[0].slot_tab_id().to_string();
        let worktree = std::env::temp_dir();
        app.engine
            .session_store
            .upsert_session(&app.engine.sessions[0].clone())
            .expect("seed the session row");
        insert_extra_tab(&mut app, &session_id, "tab-1");
        app.engine
            .session_store
            .insert_agent_tab(
                app.engine
                    .agent_tabs
                    .get(TabIdRef::new("tab-1"))
                    .expect("the seeded tab"),
            )
            .expect("seed the tab row");
        app.engine
            .providers
            .insert(TabId::new(slot), spawn_test_provider(&worktree));
        app.engine
            .providers
            .insert(TabId::new("tab-1"), spawn_test_provider(&worktree));
        app.rebuild_left_items();
        app.selected_left = agent_item(&app);
        app.center_mode = CenterMode::Agent;
        app.focus = FocusPane::Center;
        app.set_focused_tab(&session_id, "tab-1");
        app.reconcile_center_target();
        (app, session_id)
    }

    /// Run a program that ignores a close's signals in tab `tab_id`.
    fn stubborn_tab(app: &mut App, tab_id: &str) {
        let client = dux_core::pty::PtyClient::spawn(
            "/bin/sh",
            &["-c".to_string(), STUBBORN.to_string()],
            &std::env::temp_dir(),
            24,
            80,
            1_000,
        )
        .expect("spawn");
        wait_for_output(&client);
        app.engine.providers.insert(TabId::new(tab_id), client);
    }

    fn agent_item(app: &App) -> usize {
        app.left_items()
            .iter()
            .position(|item| matches!(item, LeftItem::Session(0)))
            .expect("the agent's row")
    }

    fn terminal_items(app: &App) -> Vec<usize> {
        app.left_items()
            .iter()
            .enumerate()
            .filter(|(_, item)| matches!(item, LeftItem::Terminal(_)))
            .map(|(index, _)| index)
            .collect()
    }

    fn draw(app: &mut App) -> Vec<String> {
        let mut terminal = Terminal::new(TestBackend::new(140, 44)).expect("terminal");
        terminal.draw(|frame| app.render(frame)).expect("render");
        let buffer = terminal.backend().buffer();
        (0..buffer.area.height)
            .map(|y| {
                (0..buffer.area.width)
                    .map(|x| buffer[(x, y)].symbol().to_string())
                    .collect::<String>()
            })
            .collect()
    }

    /// The agents list as the last frame drew it, one string per row.
    fn list_rows(app: &App, screen: &[String]) -> Vec<String> {
        let list = app.mouse_layout.left_list;
        screen
            .iter()
            .skip(usize::from(list.y))
            .take(usize::from(list.height))
            .map(|line| {
                line.chars()
                    .skip(usize::from(list.x))
                    .take(usize::from(list.width))
                    .collect()
            })
            .collect()
    }

    fn key(code: KeyCode, modifiers: KeyModifiers) -> KeyEvent {
        KeyEvent::new(code, modifiers)
    }

    fn close_key() -> KeyEvent {
        key(KeyCode::Char('d'), KeyModifiers::CONTROL)
    }

    /// Close the shown terminal of the selected row or dock through its dialog.
    fn close_shown_terminal(app: &mut App) -> String {
        // The strip as the person saw it decides where the pane lands.
        draw(app);
        let shown = app
            .active_terminal_id
            .clone()
            .expect("a terminal on screen");
        app.execute_command("close-tab").unwrap();
        app.resolve_confirm_delete_terminal(ConfirmAnswer::Confirm);
        assert!(
            app.engine.closing_state(&shown).is_some(),
            "test premise: the terminal is closing"
        );
        shown
    }

    /// Close the tab on screen through its dialog.
    fn close_shown_tab(app: &mut App) {
        app.close_focused_tab_prompt();
        app.resolve_confirm_close_tab(ConfirmAnswer::Confirm);
        assert!(
            app.engine.closing_state("tab-1").is_some(),
            "test premise: the tab is closing"
        );
    }

    /// Run the reaper until `id` is gone.
    fn reap_until_gone(app: &mut App, id: &str) {
        let deadline = Instant::now() + Duration::from_secs(10);
        while app.engine.closing_state(id).is_some() {
            assert!(Instant::now() < deadline, "{id} was never reaped");
            app.drain_events();
            std::thread::sleep(Duration::from_millis(20));
        }
    }

    /// The statuses on the line under `key`.
    fn statuses_under(app: &App, key: &str) -> Vec<(String, String)> {
        app.status
            .snapshot()
            .into_iter()
            .filter(|status| status.key.as_deref() == Some(key))
            .map(|status| (status.tone, status.message))
            .collect()
    }

    // ---- Outcome 1: drawn in place ----

    #[test]
    fn a_closed_terminal_row_stays_in_the_list_reading_closing() {
        let (mut app, _row) = row_app(1);
        close_shown_terminal(&mut app);

        assert_eq!(terminal_items(&app).len(), 1, "the row stays in the list");
        let screen = draw(&mut app);
        let rows = list_rows(&app, &screen);
        assert!(
            rows.iter()
                .any(|row| row.contains(crate::theme::CLOSING_GLYPH) && row.contains("Terminal")),
            "the row leads with the closing glyph: {rows:#?}"
        );
        assert!(
            rows.iter().any(|row| row.contains("Closing")),
            "the row reads Closing: {rows:#?}"
        );
    }

    #[test]
    fn a_closing_row_reads_the_name_its_card_shows() {
        let (mut app, _row) = row_app(1);
        let closed = close_shown_terminal(&mut app);
        let label = app.closing_label(&closed).expect("a closing label");

        let screen = draw(&mut app);
        let rows = list_rows(&app, &screen);
        assert!(
            screen
                .iter()
                .any(|line| line.contains(&label) && line.contains("is closing")),
            "test premise: the card names {label}: {screen:#?}"
        );
        assert!(
            rows.iter().any(|row| row.contains(&label)),
            "the row reads {label}, as its card does: {rows:#?}"
        );
    }

    /// The center pane's footer hints with focus where it is, by description.
    fn center_hints(app: &App) -> Vec<&'static str> {
        app.footer_hints_for(crate::keybindings::HintContext::Center)
            .into_iter()
            .map(|(_, description)| description)
            .collect()
    }

    #[test]
    fn the_footer_on_a_closing_terminal_or_tab_offers_neither_type_nor_reconnect() {
        let (mut row, _) = row_app(1);
        assert!(
            center_hints(&row).contains(&"Type"),
            "test premise: a live terminal offers Type: {:?}",
            center_hints(&row)
        );
        close_shown_terminal(&mut row);
        let mut dock = dock_app(2);
        dock.session_surface = dux_core::model::SessionSurface::Terminal;
        let closed = close_shown_terminal(&mut dock);
        dock.show_dock_terminal(&closed);
        let (mut tab, session_id) = tab_app();
        close_shown_tab(&mut tab);
        tab.set_focused_tab(&session_id, "tab-1");

        for (what, app) in [
            ("terminal row", &mut row),
            ("dock", &mut dock),
            ("tab", &mut tab),
        ] {
            draw(app);
            let hints = center_hints(app);
            for idle in ["Type", "Reconnect", "Fullscreen"] {
                assert!(!hints.contains(&idle), "{what} offers {idle}: {hints:?}");
            }
        }
    }

    #[test]
    fn the_footer_on_a_terminal_row_offers_no_agent_action() {
        let agent = dock_app(1);
        assert!(
            center_hints(&agent).contains(&"Rename") && center_hints(&agent).contains(&"Layout"),
            "test premise: an agent offers both: {:?}",
            center_hints(&agent)
        );
        let (mut row, _) = row_app(2);
        for state in ["open", "closing"] {
            draw(&mut row);
            let hints = center_hints(&row);
            for absent in ["Rename", "Layout", "Reconnect", "Terminal"] {
                assert!(
                    !hints.contains(&absent),
                    "an {state} terminal row offers {absent}: {hints:?}"
                );
            }
            if state == "open" {
                close_shown_terminal(&mut row);
            }
        }
    }

    /// Beside an agent that is stopped while its dock has terminals, the
    /// reconnect key starts the agent whichever part has focus, so it is
    /// offered on a closing dock terminal and a closing tab as on the agent's
    /// own part.
    #[test]
    fn the_footer_offers_reconnect_beside_a_stopped_agent_on_a_closing_part_too() {
        let mut dock = dock_app(2);
        let slot = dock.engine.sessions[0].slot_tab_id().to_string();
        dock.engine.providers.remove(TabIdRef::new(&slot));
        dock.session_surface = dux_core::model::SessionSurface::Terminal;
        let closed = close_shown_terminal(&mut dock);
        dock.show_dock_terminal(&closed);
        assert!(
            dock.selected_agent_stopped_beside_dock(),
            "test premise: the agent is stopped beside its dock"
        );
        draw(&mut dock);
        assert!(
            center_hints(&dock).contains(&"Reconnect"),
            "a closing dock terminal offers no Reconnect: {:?}",
            center_hints(&dock)
        );
        let session_id = dock.engine.sessions[0].id.clone();
        dock.set_dock_layout(&session_id, crate::app::DockLayout::Split);
        dock.session_surface = dux_core::model::SessionSurface::Agent;
        draw(&mut dock);
        assert_eq!(
            (dock.focused_part(), dock.input_target),
            (crate::app::CenterPart::Main, crate::app::InputTarget::None),
            "test premise: the agent's part has focus"
        );
        assert!(
            center_hints(&dock).contains(&"Reconnect"),
            "the agent's own part offers Reconnect: {:?}",
            center_hints(&dock)
        );

        let (mut tab, session_id) = tab_app();
        stubborn_tab(&mut tab, "tab-1");
        close_shown_tab(&mut tab);
        let slot = tab.engine.sessions[0].slot_tab_id().to_string();
        tab.engine.providers.remove(TabIdRef::new(&slot));
        tab.engine
            .create_companion_terminal(&session_id, 24, 80)
            .expect("a dock terminal");
        tab.set_dock_layout(&session_id, crate::app::DockLayout::Split);
        tab.session_surface = dux_core::model::SessionSurface::Agent;
        tab.set_focused_tab(&session_id, "tab-1");
        draw(&mut tab);
        assert!(
            tab.selected_agent_stopped_beside_dock(),
            "test premise: the agent is stopped beside its dock"
        );
        assert_eq!(
            tab.part_closing_id(tab.focused_part()).as_deref(),
            Some("tab-1"),
            "test premise: the closing tab has focus"
        );
        assert!(
            center_hints(&tab).contains(&"Reconnect"),
            "a closing tab offers no Reconnect: {:?}",
            center_hints(&tab)
        );
    }

    #[test]
    fn a_closing_row_wears_the_detached_colour() {
        let (mut app, _row) = row_app(1);
        close_shown_terminal(&mut app);
        let mut terminal = Terminal::new(TestBackend::new(140, 44)).expect("terminal");
        terminal.draw(|frame| app.render(frame)).expect("render");
        let buffer = terminal.backend().buffer();
        let list = app.mouse_layout.left_list;
        let cell = (list.y..list.bottom())
            .flat_map(|y| (list.x..list.right()).map(move |x| (x, y)))
            .find(|(x, y)| buffer[(*x, *y)].symbol() == crate::theme::CLOSING_GLYPH)
            .expect("the closing glyph is drawn");
        assert_eq!(buffer[cell].fg, app.theme.session_detached);
    }

    #[test]
    fn a_row_reads_closing_only_when_every_tab_is() {
        let (mut app, _row) = row_app(2);
        close_shown_terminal(&mut app);

        let screen = draw(&mut app);
        let rows = list_rows(&app, &screen);
        assert!(
            !rows.iter().any(|row| row.contains("Closing")),
            "a row with a live tab does not read Closing: {rows:#?}"
        );
        assert!(
            screen
                .iter()
                .any(|line| line.contains(crate::theme::CLOSING_GLYPH) && line.contains("Closing")),
            "the closed tab keeps its pill in the strip, reading Closing: {screen:#?}"
        );

        close_shown_terminal(&mut app);
        let screen = draw(&mut app);
        let rows = list_rows(&app, &screen);
        assert!(
            rows.iter().any(|row| row.contains("Closing")),
            "with every tab closing the row reads Closing: {rows:#?}"
        );
    }

    #[test]
    fn a_closed_dock_terminal_keeps_its_pill_reading_closing() {
        let mut app = dock_app(2);
        app.session_surface = dux_core::model::SessionSurface::Terminal;
        let closed = close_shown_terminal(&mut app);

        let screen = draw(&mut app);
        assert!(
            screen
                .iter()
                .any(|line| line.contains(crate::theme::CLOSING_GLYPH) && line.contains("Closing")),
            "the dock keeps a pill for {closed} reading Closing: {screen:#?}"
        );
    }

    #[test]
    fn a_closed_agent_tab_keeps_its_pill_reading_closing() {
        let (mut app, _session_id) = tab_app();
        close_shown_tab(&mut app);

        let screen = draw(&mut app);
        assert!(
            screen
                .iter()
                .any(|line| line.contains(crate::theme::CLOSING_GLYPH) && line.contains("Closing")),
            "the agent's strip keeps a pill for the tab reading Closing: {screen:#?}"
        );
    }

    // ---- Outcome 2: the cursor rests on it, a card, keys go nowhere ----

    #[test]
    fn the_cursor_on_a_closing_row_shows_its_card_and_types_nowhere() {
        let (mut app, _row) = row_app(1);
        close_shown_terminal(&mut app);
        let item = terminal_items(&app)[0];
        assert_eq!(app.selected_left, item, "the cursor stays on the row");

        let screen = draw(&mut app).join("\n");
        assert!(
            screen.contains("is closing") && screen.contains("force-stop"),
            "the pane shows the closing card: {screen}"
        );
        assert!(app.selected_terminal_surface_client().is_none());
        assert!(!app.center_takes_typing());
        app.handle_key(key(KeyCode::Char('x'), KeyModifiers::NONE))
            .unwrap();
        app.handle_key(key(KeyCode::Enter, KeyModifiers::NONE))
            .unwrap();
        assert!(matches!(app.prompt, PromptState::None));
    }

    #[test]
    fn the_cursor_rests_on_a_closing_agent_tab_and_starts_nothing() {
        let (mut app, session_id) = tab_app();
        close_shown_tab(&mut app);
        let slot = app.engine.sessions[0].slot_tab_id().to_string();
        app.set_focused_tab(&session_id, &slot);
        app.focus_tab_relative(crate::app::components::FocusStep::Forward);
        assert_eq!(
            app.focused_tab_id(&session_id),
            "tab-1",
            "the next-tab key lands on the closing tab"
        );

        let screen = draw(&mut app).join("\n");
        assert!(
            screen.contains("is closing") && !screen.contains("Tab not running"),
            "the pane shows the closing card, not the stopped tab's: {screen}"
        );
        app.handle_key(key(KeyCode::Enter, KeyModifiers::NONE))
            .unwrap();
        assert!(
            !app.engine.tab_is_live(TabIdRef::new("tab-1")),
            "nothing starts the closing tab"
        );
        assert_eq!(app.focused_tab_id(&session_id), "tab-1");
    }

    #[test]
    fn the_cursor_rests_on_a_closing_dock_terminal() {
        let mut app = dock_app(2);
        app.session_surface = dux_core::model::SessionSurface::Terminal;
        let closed = close_shown_terminal(&mut app);
        app.focus_dock_relative(crate::app::components::FocusStep::Forward);
        app.reconcile_center_target();
        assert_eq!(app.active_terminal_id.as_deref(), Some(closed.as_str()));

        let screen = draw(&mut app).join("\n");
        assert!(screen.contains("is closing"), "{screen}");
        assert!(app.selected_terminal_surface_client().is_none());
    }

    // ---- Outcome 3: one keyed busy, then exactly one final ----

    #[test]
    fn closing_a_running_tab_shows_its_busy_and_one_final_once_it_is_gone() {
        let (mut app, _session_id) = tab_app();
        close_shown_tab(&mut app);
        let key = dux_core::engine::close_pty_status_key("tab-1");

        let shown = app.status.most_recent().expect("a status");
        assert_eq!(shown.key.as_deref(), Some(key.as_str()));
        assert_eq!(shown.tone, StatusTone::Busy.as_wire());

        reap_until_gone(&mut app, "tab-1");
        let under = statuses_under(&app, &key);
        assert_eq!(under.len(), 1, "{under:?}");
        assert_eq!(under[0].0, StatusTone::Info.as_wire());
        assert!(under[0].1.starts_with("Closed the "), "{under:?}");
        let unkeyed_closed = app
            .status
            .snapshot()
            .into_iter()
            .filter(|status| status.key.is_none() && status.message.contains("Closed"))
            .count();
        assert_eq!(unkeyed_closed, 0, "no second, unkeyed final");
    }

    #[test]
    fn closing_a_terminal_shows_its_busy_and_one_final_once_it_is_gone() {
        let (mut app, _row) = row_app(2);
        let closed = close_shown_terminal(&mut app);
        let key = dux_core::engine::close_pty_status_key(&closed);
        let Some(dux_core::engine::ClosingShell::Terminal(terminal)) =
            app.engine.closing_state(&closed)
        else {
            panic!("{closed} is a closing terminal");
        };
        let label = terminal.label.clone();

        let shown = app.status.most_recent().expect("a status");
        assert_eq!(shown.key.as_deref(), Some(key.as_str()));
        assert_eq!(shown.tone, StatusTone::Busy.as_wire());
        assert_eq!(shown.message, format!("Closing {label}…"));

        assert!(app.engine.status_op_is_live(&key), "the busy is live work");

        reap_until_gone(&mut app, &closed);
        let under = statuses_under(&app, &key);
        assert_eq!(under.len(), 1, "{under:?}");
        assert_eq!(under[0].0, StatusTone::Info.as_wire());
        assert!(
            under[0].1.starts_with(&format!("Closed {label}.")),
            "{under:?}"
        );
        assert!(
            !app.engine.status_op_is_live(&key),
            "its final retired the live key"
        );
    }

    // ---- Outcome 4: the close binding asks to force-stop ----

    #[test]
    fn the_close_binding_on_a_closing_row_asks_to_force_stop_it() {
        let (mut app, _row) = stubborn_row_app(1);
        let closed = close_shown_terminal(&mut app);
        app.focus = FocusPane::Left;
        app.handle_key(close_key()).unwrap();

        let screen = draw(&mut app).join("\n");
        assert!(screen.contains("Force-stop"), "{screen}");
        app.handle_key(key(KeyCode::Enter, KeyModifiers::NONE))
            .unwrap();
        assert!(
            app.engine.closing_state(&closed).is_some(),
            "Cancel has focus, so Enter force-stops nothing"
        );
        assert!(matches!(app.prompt, PromptState::None));

        app.handle_key(close_key()).unwrap();
        app.handle_key(key(KeyCode::Tab, KeyModifiers::NONE))
            .unwrap();
        app.handle_key(key(KeyCode::Enter, KeyModifiers::NONE))
            .unwrap();
        assert!(
            app.engine
                .pending_closes
                .iter()
                .any(dux_core::engine::PendingClose::is_forced),
            "confirming sends the close with force"
        );
    }

    #[test]
    fn the_close_binding_on_a_closing_dock_terminal_asks_to_force_stop_it() {
        let mut app = stubborn_dock_app(2);
        app.session_surface = dux_core::model::SessionSurface::Terminal;
        let closed = close_shown_terminal(&mut app);
        app.show_dock_terminal(&closed);
        app.handle_key(close_key()).unwrap();
        let screen = draw(&mut app).join("\n");
        assert!(screen.contains("Force-stop"), "{screen}");
        app.resolve_confirm_delete_terminal(ConfirmAnswer::Confirm);
        assert!(
            app.engine
                .pending_closes
                .iter()
                .any(dux_core::engine::PendingClose::is_forced),
            "confirming sends the close with force"
        );
    }

    #[test]
    fn closing_a_closing_agent_tab_asks_to_force_stop_it() {
        let (mut app, _session_id) = tab_app();
        stubborn_tab(&mut app, "tab-1");
        close_shown_tab(&mut app);
        app.set_focused_tab(&app.engine.sessions[0].id.clone(), "tab-1");
        app.close_focused_tab_prompt();

        let screen = draw(&mut app).join("\n");
        assert!(screen.contains("Force-stop"), "{screen}");
        app.resolve_confirm_close_tab(ConfirmAnswer::Confirm);
        assert!(
            app.engine
                .pending_closes
                .iter()
                .any(dux_core::engine::PendingClose::is_forced),
            "confirming sends the close with force"
        );
    }

    #[test]
    fn the_force_stop_dialog_closes_when_its_terminal_leaves() {
        let (mut app, _row) = row_app(1);
        let closed = close_shown_terminal(&mut app);
        app.focus = FocusPane::Left;
        app.handle_key(close_key()).unwrap();
        assert!(!matches!(app.prompt, PromptState::None), "the dialog is up");

        reap_until_gone(&mut app, &closed);
        assert!(matches!(app.prompt, PromptState::None));
    }

    #[test]
    fn the_force_stop_dialog_closes_when_its_tab_leaves() {
        let (mut app, _session_id) = tab_app();
        close_shown_tab(&mut app);
        app.set_focused_tab(&app.engine.sessions[0].id.clone(), "tab-1");
        app.close_focused_tab_prompt();
        assert!(!matches!(app.prompt, PromptState::None), "the dialog is up");

        reap_until_gone(&mut app, "tab-1");
        assert!(matches!(app.prompt, PromptState::None));
    }

    // ---- Outcome 5: the reaper rebuilds the list and strips ----

    #[test]
    fn the_list_drops_a_reaped_row_and_the_cursor_lands_beside_it() {
        let (mut app, row) = row_app(1);
        let closed = close_shown_terminal(&mut app);
        let place = app.selected_left;
        reap_until_gone(&mut app, &closed);

        assert!(app.engine.terminal_rows.get(&row).is_none());
        assert!(terminal_items(&app).is_empty(), "the row left the list");
        assert!(!app.left_list.cursor_parked, "the cursor lands on a row");
        assert_eq!(
            app.selected_left, place,
            "it lands on the row that took the closed row's place"
        );
    }

    #[test]
    fn a_reaped_dock_terminal_leaves_the_strip_and_the_dock_shows_its_neighbour() {
        let mut app = dock_app(2);
        app.session_surface = dux_core::model::SessionSurface::Terminal;
        let closed = close_shown_terminal(&mut app);
        app.show_dock_terminal(&closed);
        reap_until_gone(&mut app, &closed);
        app.reconcile_center_target();

        let screen = draw(&mut app);
        assert!(
            !screen.iter().any(|line| line.contains("Closing")),
            "no closing pill is left: {screen:#?}"
        );
        let shown = app
            .active_terminal_id
            .clone()
            .expect("a terminal on screen");
        assert!(app.engine.companion_terminals.contains_key(&shown));
    }

    // ---- Outcome 6: the key is named through the bindings ----

    #[test]
    fn the_card_and_the_dialog_name_the_rebound_close_key() {
        let bindings = bindings_with_overrides(&[(Action::DeleteSession, &["ctrl-q"])]);
        let (mut app, _row) = row_app_with(bindings, 1);
        close_shown_terminal(&mut app);
        let label = app.bindings.label_for(Action::DeleteSession);

        let screen = draw(&mut app);
        assert!(
            screen
                .iter()
                .any(|line| line.contains(&label) && line.contains("force-stop")),
            "the card names {label}: {screen:#?}"
        );
    }

    /// The close-tab key is bound in no pane, so pressing it reaches nothing,
    /// and the tab card names the command that does.
    #[test]
    fn the_tab_card_names_close_tab_when_no_key_reaches_it() {
        let bindings = bindings_with_overrides(&[(Action::CloseTab, &["ctrl-w"])]);
        let (mut app, session_id) = tab_app_with(bindings);
        close_shown_tab(&mut app);
        app.set_focused_tab(&session_id, "tab-1");
        let label = app.bindings.label_for(Action::CloseTab);

        let line = card_instruction(&draw(&mut app));
        assert!(!line.contains(&label), "{line}");
        assert!(line.contains("Run close-tab again"), "{line}");
    }

    /// The card's sentence that says how to force-stop, read across the rows
    /// it wraps over with the box drawing and the chips' padding taken out.
    fn card_instruction(screen: &[String]) -> String {
        let flat = screen
            .join(" ")
            .replace(['│', '╭', '╮', '╰', '╯', '─'], " ")
            .split_whitespace()
            .collect::<Vec<_>>()
            .join(" ");
        let end = flat
            .find("to force-stop it now.")
            .unwrap_or_else(|| panic!("no instruction on the card: {screen:#?}"));
        let start = flat[..end]
            .rfind("exit.")
            .map_or(0, |at| at + "exit.".len());
        flat[start..end + "to force-stop it now.".len()]
            .trim()
            .to_string()
    }

    // ---- The card names a key only where the key force-stops it ----

    #[test]
    fn a_closing_tab_of_a_row_with_a_live_tab_names_close_tab_with_the_list_focused() {
        let (mut app, row) = stubborn_row_app(2);
        let closed = close_shown_terminal(&mut app);
        app.terminal_row_shown.insert(row, closed);
        app.focus = FocusPane::Left;
        let key = app.bindings.label_for(Action::DeleteSession);

        let line = card_instruction(&draw(&mut app));

        assert!(
            !line.contains(&key),
            "{key} opens the whole row's dialog here: {line}"
        );
        assert!(line.contains("close-tab"), "{line}");
    }

    #[test]
    fn a_closing_dock_terminal_with_the_agent_focused_names_no_key() {
        let mut app = stubborn_dock_app(2);
        app.session_surface = dux_core::model::SessionSurface::Terminal;
        let closed = close_shown_terminal(&mut app);
        app.show_dock_terminal(&closed);
        app.session_surface = dux_core::model::SessionSurface::Agent;
        let key = app.bindings.label_for(Action::DeleteSession);

        let line = card_instruction(&draw(&mut app));

        assert!(!line.contains(&key), "{key} deletes the agent here: {line}");
        assert!(
            line.contains("Move the focus to it, then run close-tab"),
            "{line}"
        );
    }

    // ---- Every action on a closing thing says why it did nothing ----

    #[test]
    fn tab_commands_on_a_closing_tab_say_it_is_closing() {
        let (mut app, session_id) = tab_app();
        stubborn_tab(&mut app, "tab-1");
        close_shown_tab(&mut app);
        app.set_focused_tab(&session_id, "tab-1");
        for command in [
            "stop-agent-tab",
            "start-new-conversation",
            "make-first-tab",
            "move-tab-left",
            "move-tab-right",
        ] {
            app.status.set(Instant::now(), None, StatusTone::Info, "");

            app.execute_command(command).unwrap();

            let said = app.status.text();
            assert!(said.contains("is already closing"), "{command}: {said}");
            assert!(!said.contains("unknown"), "{command}: {said}");
            assert!(app.engine.closing_state("tab-1").is_some(), "{command}");
        }
    }

    #[test]
    fn moving_a_closing_dock_terminal_says_it_is_closing() {
        let mut app = stubborn_dock_app(2);
        app.session_surface = dux_core::model::SessionSurface::Terminal;
        let closed = close_shown_terminal(&mut app);
        app.show_dock_terminal(&closed);
        app.status.set(Instant::now(), None, StatusTone::Info, "");

        app.execute_command("move-tab-left").unwrap();

        assert!(
            app.status.text().contains("is already closing"),
            "{}",
            app.status.text()
        );
    }

    #[test]
    fn a_new_terminal_from_a_closing_row_opens_one_for_its_owner() {
        let (mut app, _row) = stubborn_row_app(1);
        close_shown_terminal(&mut app);
        app.focus = FocusPane::Left;

        app.spawn_terminal_for_selected_terminal();

        assert_eq!(
            app.engine.companion_terminals.len(),
            1,
            "{}",
            app.status.text()
        );
    }

    #[test]
    fn a_new_tab_on_a_closing_row_says_why_it_opened_none() {
        let (mut app, row) = stubborn_row_app(1);
        close_shown_terminal(&mut app);
        app.focus = FocusPane::Left;

        app.execute_command("add-terminal-tab").unwrap();

        assert_eq!(
            app.engine
                .terminal_rows
                .get(&row)
                .expect("the row")
                .tabs
                .len(),
            1
        );
        assert!(
            app.status.text().contains("is closing"),
            "{}",
            app.status.text()
        );
    }

    // ---- Dialogs close when what they would do changes ----

    #[test]
    fn the_whole_row_dialog_closes_when_its_last_live_tab_closes_elsewhere() {
        let (mut app, row) = stubborn_row_app(2);
        let closed = close_shown_terminal(&mut app);
        app.focus = FocusPane::Left;
        app.confirm_close_terminal_row();
        assert!(
            matches!(
                app.prompt,
                PromptState::ConfirmDeleteTerminal {
                    whole_row: Some(_),
                    ..
                }
            ),
            "test premise: the whole-row dialog is up"
        );
        let live = app
            .open_terminal_row_tabs(&row)
            .into_iter()
            .find(|tab| *tab != closed)
            .expect("the live tab");

        app.engine
            .apply(dux_core::engine::Command::DeleteTerminal {
                terminal_id: live,
                force: false,
            })
            .expect("closed elsewhere");
        app.drain_events();

        assert!(matches!(app.prompt, PromptState::None));
    }

    #[test]
    fn a_polite_close_tab_dialog_closes_when_its_tab_starts_closing_elsewhere() {
        let (mut app, session_id) = tab_app();
        stubborn_tab(&mut app, "tab-1");
        app.close_focused_tab_prompt();
        assert!(
            matches!(app.prompt, PromptState::ConfirmCloseTab { .. }),
            "test premise: the close dialog is up"
        );

        app.engine
            .close_tab(&session_id, "tab-1")
            .expect("closed elsewhere");
        app.drain_events();

        assert!(matches!(app.prompt, PromptState::None));
    }

    #[test]
    fn a_polite_close_of_a_tab_closing_elsewhere_says_already_closing() {
        let (mut app, session_id) = tab_app();
        stubborn_tab(&mut app, "tab-1");
        app.close_focused_tab_prompt();
        app.engine
            .close_tab(&session_id, "tab-1")
            .expect("closed elsewhere");

        app.resolve_confirm_close_tab(ConfirmAnswer::Confirm);

        let said = app.status.text();
        assert!(said.contains("is already closing"), "{said}");
        assert!(!said.contains("unknown"), "{said}");
    }

    // ---- A closing row keeps its place and its search ----

    #[test]
    fn a_closing_row_sorts_by_its_output_time_as_it_was_closed() {
        let (mut app, _row) = stubborn_row_app(1);
        let shown = app.active_terminal_id.clone().expect("a terminal");
        let printed = chrono::Utc::now() - chrono::Duration::minutes(3);
        app.engine
            .terminal_activity_at
            .insert(shown.clone(), printed);
        close_shown_terminal(&mut app);

        let facts = app.list_terminal_facts(std::slice::from_ref(&shown));

        assert_eq!(facts[0].updated_at, printed);
    }

    #[test]
    fn a_closing_project_terminal_row_matches_a_search_for_its_project() {
        let mut app = test_app(default_bindings());
        app.engine.config.terminal.command = "sh".to_string();
        app.engine.config.terminal.args = vec!["-c".to_string(), STUBBORN.to_string()];
        let project = app.engine.projects[0].clone();
        let (id, _) = app
            .engine
            .create_project_terminal(&project.id, 24, 80)
            .expect("a project terminal");
        wait_for_output(&app.engine.companion_terminals[&id].client);
        app.engine
            .apply(dux_core::engine::Command::DeleteTerminal {
                terminal_id: id,
                force: false,
            })
            .expect("closed");

        app.agent_filter = Some(crate::app::TextInput::with_text(project.name.clone()));
        app.rebuild_left_items();

        assert_eq!(
            terminal_items(&app).len(),
            1,
            "the closing row matches by its project"
        );
    }

    // ---- What the agent pane and its strips count and name ----

    #[test]
    fn the_agent_pane_does_not_count_a_closing_terminal() {
        let mut app = stubborn_dock_app(2);
        app.session_surface = dux_core::model::SessionSurface::Terminal;
        close_shown_terminal(&mut app);

        let title = app.center_pane_agent_title();

        assert!(title.ends_with("(+ 1 terminal)"), "{title}");
    }

    #[test]
    fn a_closing_tab_and_a_live_tab_never_share_a_label() {
        let (mut app, session_id) = tab_app();
        let slot = app.engine.sessions[0].slot_tab_id().to_string();
        stubborn_tab(&mut app, &slot);
        app.set_focused_tab(&session_id, &slot);
        app.close_focused_tab_prompt();
        app.resolve_confirm_close_tab(ConfirmAnswer::Confirm);
        assert!(app.engine.closing_state(&slot).is_some(), "test premise");

        let session = app.engine.sessions[0].clone();
        let strip = app.strip_tab_ids(&session_id);
        let items = app.tab_strip_items(&session, &strip);

        let closing: Vec<String> = items
            .iter()
            .filter(|item| item.life == crate::app::render::PillLife::Closing)
            .map(|item| item.label.trim_end_matches(" · Closing").to_string())
            .collect();
        let live: Vec<&String> = items
            .iter()
            .filter(|item| item.life == crate::app::render::PillLife::Open)
            .map(|item| &item.label)
            .collect();
        assert_eq!(closing.len(), 1, "{closing:?} beside {live:?}");
        assert!(!live.contains(&&closing[0]), "{closing:?} beside {live:?}");
    }

    #[test]
    fn a_closing_pill_and_its_word_wear_the_detached_colour() {
        let (mut app, _session_id) = tab_app();
        stubborn_tab(&mut app, "tab-1");
        close_shown_tab(&mut app);
        let mut terminal = Terminal::new(TestBackend::new(140, 44)).expect("terminal");
        terminal.draw(|frame| app.render(frame)).expect("render");
        let buffer = terminal.backend().buffer();
        let list = app.mouse_layout.left_list;
        let row = (0..buffer.area.height)
            .find(|&y| {
                (list.right()..buffer.area.width)
                    .any(|x| buffer[(x, y)].symbol() == crate::theme::CLOSING_GLYPH)
            })
            .expect("a closing pill in the strip");
        let glyph = (list.right()..buffer.area.width)
            .find(|&x| buffer[(x, row)].symbol() == crate::theme::CLOSING_GLYPH)
            .expect("the glyph");
        assert_eq!(buffer[(glyph, row)].fg, app.theme.session_detached);
        let word = (glyph..buffer.area.width.saturating_sub(7))
            .find(|&x| {
                (0..7)
                    .map(|i| buffer[(x + i, row)].symbol())
                    .collect::<String>()
                    == "Closing"
            })
            .expect("the word Closing on the pill");
        assert_eq!(buffer[(word, row)].fg, app.theme.session_detached);
    }

    /// The neighbour is a third tab to the right, not the agent's first tab,
    /// which is also where the pane falls back to when nothing lands it.
    #[test]
    fn a_reaped_closing_tab_on_screen_lands_on_its_neighbour() {
        let (mut app, session_id) = tab_app();
        insert_extra_tab(&mut app, &session_id, "tab-2");
        app.engine.providers.insert(
            TabId::new("tab-2"),
            spawn_test_provider(&std::env::temp_dir()),
        );
        assert_eq!(
            app.strip_tab_ids(&session_id)[1..],
            ["tab-1".to_string(), "tab-2".to_string()],
            "test premise: tab-2 is right of tab-1"
        );
        close_shown_tab(&mut app);
        app.set_focused_tab(&session_id, "tab-1");
        draw(&mut app);

        reap_until_gone(&mut app, "tab-1");
        draw(&mut app);

        assert_eq!(app.focused_tab_id(&session_id), "tab-2");
    }

    #[test]
    fn a_row_that_becomes_closing_keeps_its_name_and_sort_keys() {
        let (mut app, row) = stubborn_row_app(2);
        let tabs = app
            .engine
            .terminal_rows
            .get(&row)
            .expect("the row")
            .tabs
            .clone();
        let (first, second) = (tabs[0].clone(), tabs[1].clone());
        let older = chrono::Utc::now() - chrono::Duration::hours(2);
        app.engine
            .companion_terminals
            .get_mut(&first)
            .expect("the first tab")
            .created_at = older;
        let second_terminal = &app.engine.companion_terminals[&second];
        let (name, created) = (second_terminal.label.clone(), second_terminal.created_at);
        let close = |app: &mut App, id: &str| {
            app.engine
                .apply(dux_core::engine::Command::DeleteTerminal {
                    terminal_id: id.to_string(),
                    force: false,
                })
                .expect("closed");
        };
        close(&mut app, &first);
        let before = app
            .list_terminal_facts(std::slice::from_ref(&second))
            .into_iter()
            .map(|facts| (facts.name.to_string(), facts.created_at, facts.updated_at))
            .collect::<Vec<_>>();
        assert_eq!(
            (before[0].0.as_str(), before[0].1),
            (name.as_str(), created)
        );

        close(&mut app, &second);
        app.rebuild_left_items();
        let listed = app.list_terminal_ids();
        let after: Vec<_> = app
            .list_terminal_facts(&listed)
            .into_iter()
            .map(|facts| (facts.name.to_string(), facts.created_at, facts.updated_at))
            .collect();

        assert_eq!(after, before, "one closing row, keyed as it was");
    }

    /// A row whose tabs are a closing one and one that is neither open nor
    /// closing, such as a shell gone before it left its row, keeps its place
    /// in the list under its closing tab's name.
    #[test]
    fn a_closing_row_with_a_tab_neither_open_nor_closing_keeps_its_place() {
        let (mut app, row) = stubborn_row_app(2);
        let tabs = app
            .engine
            .terminal_rows
            .get(&row)
            .expect("the row")
            .tabs
            .clone();
        let name = app.engine.companion_terminals[&tabs[0]].label.clone();
        app.engine
            .apply(dux_core::engine::Command::DeleteTerminal {
                terminal_id: tabs[0].clone(),
                force: false,
            })
            .expect("closed");
        app.engine
            .companion_terminals
            .remove(&tabs[1])
            .expect("the second tab");
        app.rebuild_left_items();

        let listed = app.list_terminal_ids();
        let facts = app.list_terminal_facts(&listed);

        assert_eq!(listed, [tabs[0].clone()]);
        let names: Vec<&str> = facts.iter().map(|facts| facts.name).collect();
        assert_eq!(names, [name.as_str()], "one row, named by its closing tab");
        assert_eq!(terminal_items(&app).len(), 1, "the row keeps its place");
    }

    #[test]
    fn a_closing_row_matches_a_search_for_the_program_it_was_running() {
        let (mut app, _row) = stubborn_row_app(1);
        let shown = app.active_terminal_id.clone().expect("a terminal");
        app.engine
            .companion_terminals
            .get_mut(&shown)
            .expect("the terminal")
            .foreground_cmd = Some("htop".to_string());
        close_shown_terminal(&mut app);

        app.agent_filter = Some(crate::app::TextInput::with_text("htop".to_string()));
        app.rebuild_left_items();

        assert_eq!(terminal_items(&app).len(), 1);
    }

    #[test]
    fn a_request_of_a_closing_tab_hears_it_is_already_closing_at_once() {
        let (mut app, _session_id) = tab_app();
        stubborn_tab(&mut app, "tab-1");
        close_shown_tab(&mut app);

        assert!(app.refused_as_closing("tab-1"));

        let shown = app.status.most_recent().expect("a status");
        assert!(
            shown.message.contains("is already closing"),
            "{}",
            shown.message
        );
        assert_eq!(shown.tone, StatusTone::Warning.as_wire());
    }
}
