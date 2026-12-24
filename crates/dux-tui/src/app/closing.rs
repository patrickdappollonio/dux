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
use super::{App, CenterPart, ConfirmFocus, PromptState};
use crate::keybindings::Action;
use dux_core::engine::{ClosingShell, OnClosing};
use dux_core::ids::TabIdRef;
use dux_core::model::TerminalOwner;
use dux_core::prose::Prose;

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
        let mut ids = self.session_tab_ids(session_id);
        let slot_position = self
            .engine
            .slot_tab_positions
            .get(session_id)
            .copied()
            .unwrap_or(0);
        let position = |id: &str| {
            self.engine
                .agent_tabs
                .get(TabIdRef::new(id))
                .map_or(slot_position, |tab| tab.sort_order)
        };
        for (id, tab) in self.engine.closing_tabs_of(session_id) {
            let at = ids
                .iter()
                .position(|live| position(live) > tab.position)
                .unwrap_or(ids.len());
            ids.insert(at, id.to_string());
        }
        ids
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

    /// Whether the list row of closing terminal `id` passes a live sidebar
    /// query, by the label it had.
    pub(crate) fn closing_row_matches_filter(&self, id: &str, query: &str) -> bool {
        match self.engine.closing_state(id) {
            Some(ClosingShell::Terminal(terminal)) => {
                dux_core::agent_search::matches_terminal(&terminal.label, None, "", "", query)
            }
            Some(ClosingShell::Tab(_)) | None => false,
        }
    }

    /// The label closing terminal or tab `id` goes by.
    pub(crate) fn closing_label(&self, id: &str) -> Option<String> {
        Some(match self.engine.closing_state(id)? {
            ClosingShell::Terminal(terminal) => terminal.label.clone(),
            ClosingShell::Tab(tab) => dux_core::agent_tabs::prose_tab_label(&tab.label),
        })
    }

    /// The key that closes `id` again, which force-stops it; empty when the
    /// action has no key.
    fn force_stop_key(&self, id: &str) -> String {
        match self.engine.closing_state(id) {
            Some(ClosingShell::Tab(_)) => self.bindings.label_for(Action::CloseTab),
            Some(ClosingShell::Terminal(_)) | None => {
                self.bindings.label_for(Action::DeleteSession)
            }
        }
    }

    /// The card a pane shows in place of closing terminal or tab `id`: that it
    /// is closing, and that closing it again force-stops it.
    pub(super) fn render_closing_card(&mut self, frame: &mut Frame<'_>, area: Rect, id: &str) {
        const RANK_AGAIN: u16 = 1;
        const RANK_CLOSING: u16 = 0;
        self.welcome_logo.visible = false;
        let Some(shell) = self.engine.closing_state(id) else {
            return;
        };
        let label = self.closing_label(id).unwrap_or_default();
        let closing = match shell {
            ClosingShell::Terminal(_) => Prose::new()
                .text("Terminal ")
                .name(label)
                .text(" is closing: dux is waiting for its shell to exit."),
            ClosingShell::Tab(_) => Prose::new()
                .text("The ")
                .name(label)
                .text(" tab is closing: dux is waiting for its program to exit."),
        };
        let key = self.force_stop_key(id);
        let again = if key.is_empty() {
            CardContent::Sentence(
                Prose::new()
                    .text("Run ")
                    .name("close-tab")
                    .text(" again to force-stop it now."),
            )
        } else {
            CardContent::KeyHint {
                before: "Press ".to_string(),
                key,
                after: " to force-stop it now.".to_string(),
            }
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
        let key = self.force_stop_key(id);
        let hints = if key.is_empty() {
            Vec::new()
        } else {
            vec![Hint::key(key, "force-stop").pinned()]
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

    /// Force-stop closing tab `tab_id` of agent `session_id`, which the force
    /// dialog confirmed.
    pub(crate) fn force_stop_closing_tab(&mut self, session_id: &str, tab_id: &str) {
        let Some(sent) = self.row_force_stop_tab(session_id, tab_id) else {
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
        let mut app = test_app(bindings);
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

    /// The test agent running, with `terminals` terminals running `cat` in its
    /// dock, selected, with focus on the center pane.
    fn dock_app(terminals: usize) -> App {
        let mut app = test_app(default_bindings());
        app.engine.config.terminal.command = "cat".to_string();
        app.engine.config.terminal.args = Vec::new();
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

        let shown = app.status.most_recent().expect("a status");
        assert_eq!(shown.key.as_deref(), Some(key.as_str()));
        assert_eq!(shown.tone, StatusTone::Busy.as_wire());

        reap_until_gone(&mut app, &closed);
        let under = statuses_under(&app, &key);
        assert_eq!(under.len(), 1, "{under:?}");
        assert_eq!(under[0].0, StatusTone::Info.as_wire());
        assert!(under[0].1.starts_with("Closed terminal"), "{under:?}");
    }

    // ---- Outcome 4: the close binding asks to force-stop ----

    #[test]
    fn the_close_binding_on_a_closing_row_asks_to_force_stop_it() {
        let (mut app, _row) = row_app(1);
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
                .any(|close| close.forced_on_request),
            "confirming sends the close with force"
        );
    }

    #[test]
    fn the_close_binding_on_a_closing_dock_terminal_asks_to_force_stop_it() {
        let mut app = dock_app(2);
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
                .any(|close| close.forced_on_request),
            "confirming sends the close with force"
        );
    }

    #[test]
    fn closing_a_closing_agent_tab_asks_to_force_stop_it() {
        let (mut app, _session_id) = tab_app();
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
                .any(|close| close.forced_on_request),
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

    #[test]
    fn the_tab_card_names_the_rebound_close_tab_key() {
        let bindings = bindings_with_overrides(&[(Action::CloseTab, &["ctrl-w"])]);
        let (mut app, session_id) = tab_app_with(bindings);
        close_shown_tab(&mut app);
        app.set_focused_tab(&session_id, "tab-1");
        let label = app.bindings.label_for(Action::CloseTab);

        let screen = draw(&mut app);
        assert!(
            screen
                .iter()
                .any(|line| line.contains(&label) && line.contains("force-stop")),
            "the card names {label}: {screen:#?}"
        );
    }
}
