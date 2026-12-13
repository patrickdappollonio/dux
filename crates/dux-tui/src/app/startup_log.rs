//! The startup command log viewer and its picker: keys, width reconciliation,
//! the filter and the selection geometry over the rows the log kept.

use super::components::next_focus;
use super::components::wrap_lines::cluster_width;
use super::macros::configure_project_text_input_mut;
use super::modal::focus_move_step;
use super::mouse_events::wheel_lines;
use super::mouse_targets::{contains_point, cursor_from_single_line_click};
use super::{
    App, ConfigureFieldFocus, FullscreenOverlay, InputTarget, MouseClickTarget, OverlayMouseLayout,
    PromptState, StartupCommandLogFocus, StartupCommandLogPrompt, exit_search_clearing_filter,
};
use crate::keybindings::{Action, BindingScope};
use crossterm::event::{KeyCode, KeyEvent, MouseButton, MouseEvent, MouseEventKind};
use dux_core::pty::ScrollDirection;
use ratatui::layout::Rect;

/// Terminal rows one startup-log run occupies in the picker: the file name, then
/// its timestamp. The renderer asserts against it so click mapping cannot drift.
pub(crate) const STARTUP_LOG_ROW_HEIGHT: u16 = 2;

pub(crate) fn startup_command_log_visual_lines(content: &str, width: u16) -> Vec<String> {
    use unicode_segmentation::UnicodeSegmentation;

    #[cfg(test)]
    STARTUP_LOG_WRAPS.with(|wraps| wraps.set(wraps.get() + 1));
    if width == 0 {
        return Vec::new();
    }
    let width = usize::from(width);
    let mut lines = Vec::new();
    for line in content.split('\n') {
        if line.is_empty() {
            lines.push(String::new());
            continue;
        }
        // Rows are filled by drawn columns, so a row of wide glyphs is pane-wide;
        // a glyph wider than the pane still gets a row of its own.
        let mut row = String::new();
        let mut used = 0usize;
        for glyph in line.graphemes(true) {
            let glyph_width = cluster_width(glyph);
            if used + glyph_width > width && !row.is_empty() {
                lines.push(std::mem::take(&mut row));
                used = 0;
            }
            row.push_str(glyph);
            used += glyph_width;
        }
        lines.push(row);
    }
    lines
}

/// The selection row that names wrapped log row `log_row`, for a startup-log
/// selection whose row 0 is `base`; `None` for a row it cannot name.
pub(crate) fn startup_log_selection_row(base: u32, log_row: u32) -> Option<u16> {
    log_row
        .checked_sub(base)
        .and_then(|row| u16::try_from(row).ok())
}

/// The glyphs of one wrapped startup-log row with their start columns. This is
/// the one place the log's columns are decided, for drawing and selection copy.
pub(crate) fn startup_log_row_glyphs(row: &str) -> Vec<(u16, &str)> {
    use unicode_segmentation::UnicodeSegmentation;

    let mut col = 0u16;
    row.graphemes(true)
        .map(|glyph| {
            let at = col;
            let width = u16::try_from(cluster_width(glyph)).unwrap_or(u16::MAX);
            col = col.saturating_add(width);
            (at, glyph)
        })
        .collect()
}

fn startup_command_log_max_scroll(prompt: &StartupCommandLogPrompt, body: Option<Rect>) -> u32 {
    let Some(body) = body else {
        return u32::MAX;
    };
    let lines = crate::app::startup_log_rows(
        &prompt.content,
        &prompt.wrapped,
        prompt.wrap_width,
        body.width,
    );
    u32::try_from(lines.len())
        .unwrap_or(u32::MAX)
        .saturating_sub(u32::from(body.height))
}

fn scroll_startup_command_log(
    prompt: &mut StartupCommandLogPrompt,
    body: Option<Rect>,
    delta: i16,
) {
    if delta >= 0 {
        prompt.scroll_offset = prompt
            .scroll_offset
            .saturating_add(u32::from(delta.cast_unsigned()))
            .min(startup_command_log_max_scroll(prompt, body));
    } else {
        prompt.scroll_offset = prompt
            .scroll_offset
            .saturating_sub(u32::from(delta.unsigned_abs()));
    }
}

#[cfg(test)]
thread_local! {
    /// How many times this thread has wrapped a startup log, so a test can tell
    /// one wrap per frame from several.
    pub(crate) static STARTUP_LOG_WRAPS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

impl App {
    fn startup_log_viewer_max_scroll(&self) -> u32 {
        let Some(viewer) = &self.startup_log_viewer else {
            return 0;
        };
        let Some(area) = self.mouse_layout.focused_term else {
            return 0;
        };
        let lines = crate::app::startup_log_rows(
            &viewer.content,
            &viewer.wrapped,
            viewer.wrap_width,
            area.width,
        );
        u32::try_from(lines.len())
            .unwrap_or(u32::MAX)
            .saturating_sub(u32::from(area.height))
    }

    fn scroll_startup_log_viewer(&mut self, delta: i16) {
        let max_scroll = self.startup_log_viewer_max_scroll();
        let Some(viewer) = &mut self.startup_log_viewer else {
            return;
        };
        if delta >= 0 {
            viewer.scroll_offset = viewer
                .scroll_offset
                .saturating_add(u32::from(delta.cast_unsigned()))
                .min(max_scroll);
        } else {
            viewer.scroll_offset = viewer
                .scroll_offset
                .saturating_sub(u32::from(delta.unsigned_abs()));
        }
    }

    /// Keep the fullscreen startup log's wrapped rows at `area`'s width, and
    /// retire index state that only made sense at the old width: a width change
    /// makes every wrapped index name different text, so the selection is
    /// dropped and the search's offset is rebased.
    pub(crate) fn reconcile_startup_log_viewer_width(&mut self, area: Rect) {
        let Some(viewer) = self.startup_log_viewer.as_mut() else {
            return;
        };
        if viewer.wrap_width == area.width && !viewer.wrapped.is_empty() {
            return;
        }
        let known = viewer.wrap_width != 0;
        let query = viewer.search.text.trim().to_lowercase();
        // The rows kept from the old width still name the search's old offset.
        let offset_is_the_searchs = known
            && !query.is_empty()
            && viewer
                .wrapped
                .iter()
                .position(|line| line.to_lowercase().contains(&query))
                .and_then(|index| u32::try_from(index).ok())
                .is_some_and(|old_index| old_index == viewer.scroll_offset);
        let lines = startup_command_log_visual_lines(&viewer.content, area.width);
        let max_scroll = u32::try_from(lines.len())
            .unwrap_or(u32::MAX)
            .saturating_sub(u32::from(area.height));
        // Rebase only while the offset is still the search's: anywhere else
        // the user scrolled away, and a resize clamps rather than snapping back.
        let rebased = if offset_is_the_searchs {
            lines
                .iter()
                .position(|line| line.to_lowercase().contains(&query))
                .and_then(|index| u32::try_from(index).ok())
        } else {
            None
        };
        viewer.wrapped = lines;
        viewer.wrap_width = area.width;
        if !known {
            return;
        }
        viewer.scroll_offset = rebased.unwrap_or(viewer.scroll_offset).min(max_scroll);
        self.startup_log_selection = None;
    }

    /// Keep the picker's wrapped rows at `body`'s width, and clamp a scroll
    /// offset that named rows at the old width.
    pub(crate) fn reconcile_startup_command_log_width(&mut self, body: Rect) {
        let PromptState::StartupCommandLogs(prompt) = &mut self.prompt else {
            return;
        };
        if prompt.wrap_width == body.width && !prompt.wrapped.is_empty() {
            return;
        }
        let known = prompt.wrap_width != 0;
        prompt.wrapped = startup_command_log_visual_lines(&prompt.content, body.width);
        prompt.wrap_width = body.width;
        if !known {
            return;
        }
        // The picker's filter searches RUNS, not the body text, so there is no
        // logical match to rebase onto here; clamping is all this half can do.
        let max_scroll = u32::try_from(prompt.wrapped.len())
            .unwrap_or(u32::MAX)
            .saturating_sub(u32::from(body.height));
        prompt.scroll_offset = prompt.scroll_offset.min(max_scroll);
        self.startup_log_selection = None;
    }

    pub(super) fn update_startup_log_search_scroll(&mut self) {
        let Some(viewer) = &mut self.startup_log_viewer else {
            return;
        };
        let query = viewer.search.text.trim().to_lowercase();
        if query.is_empty() {
            viewer.scroll_offset = 0;
            return;
        }
        let Some(width) = self.mouse_layout.focused_term.map(|area| area.width) else {
            return;
        };
        let lines = crate::app::startup_log_rows(
            &viewer.content,
            &viewer.wrapped,
            viewer.wrap_width,
            width,
        );
        if let Some(index) = lines
            .iter()
            .position(|line| line.to_lowercase().contains(&query))
        {
            viewer.scroll_offset = u32::try_from(index).unwrap_or(u32::MAX);
        } else {
            self.set_info("No startup command log search matches.");
        }
    }

    pub(super) fn handle_startup_log_viewer_key(&mut self, key: KeyEvent) {
        let startup_action = self.bindings.lookup(&key, BindingScope::StartupCommandLogs);
        let center_action = self.bindings.lookup(&key, BindingScope::Center);
        let global_action = self.bindings.lookup(&key, BindingScope::Global);
        let dialog_action = self.bindings.lookup(&key, BindingScope::Dialog);
        let action = startup_action
            .or(center_action)
            .or(global_action)
            .or(dialog_action);

        // The viewer's search row has text rows, not rows to pick: Confirm commits
        // the query and leaves search, and Close also clears it. While the row is
        // up, dialog Confirm and Close take precedence over the center-pane bindings.
        if self
            .startup_log_viewer
            .as_ref()
            .is_some_and(|viewer| viewer.searching)
        {
            let search_action = match dialog_action {
                Some(Action::Confirm | Action::CloseOverlay) => dialog_action,
                _ => action,
            };
            match search_action {
                Some(Action::CloseOverlay) => {
                    if let Some(viewer) = &mut self.startup_log_viewer {
                        exit_search_clearing_filter(&mut viewer.searching, &mut viewer.search);
                    }
                    return;
                }
                Some(Action::SearchToggle | Action::Confirm) => {
                    if let Some(viewer) = &mut self.startup_log_viewer {
                        viewer.searching = false;
                    }
                    return;
                }
                // The search row owns exactly the keys `TextInput::handle_key`
                // consumes; vertical and paging keys fall through and scroll.
                _ => {
                    let Some(viewer) = self.startup_log_viewer.as_mut() else {
                        return;
                    };
                    let before = viewer.search.text.clone();
                    if viewer.search.handle_key(key) {
                        // Only a changed QUERY re-aims the scroll; a caret move
                        // is consumed but must leave the view where it is.
                        let changed = viewer.search.text != before;
                        if changed {
                            self.update_startup_log_search_scroll();
                        }
                        return;
                    }
                }
            }
        }

        match action {
            Some(Action::CloseOverlay) => {
                self.close_top_overlay();
            }
            Some(Action::SearchToggle) => {
                if let Some(viewer) = &mut self.startup_log_viewer {
                    viewer.searching = true;
                }
            }
            Some(Action::ScrollPageDown) => {
                let page = self
                    .mouse_layout
                    .focused_term
                    .map_or(10, |area| area.height);
                self.scroll_startup_log_viewer(page.max(1).cast_signed());
            }
            Some(Action::ScrollPageUp) => {
                let page = self
                    .mouse_layout
                    .focused_term
                    .map_or(10, |area| area.height);
                self.scroll_startup_log_viewer(-page.max(1).cast_signed());
            }
            Some(Action::ScrollLineDown | Action::MoveDown) => {
                self.scroll_startup_log_viewer(1);
            }
            Some(Action::ScrollLineUp | Action::MoveUp) => {
                self.scroll_startup_log_viewer(-1);
            }
            Some(Action::ScrollToBottom) => {
                let max_scroll = self.startup_log_viewer_max_scroll();
                if let Some(viewer) = &mut self.startup_log_viewer {
                    viewer.scroll_offset = max_scroll;
                }
            }
            Some(Action::ScrollToTop) => {
                if let Some(viewer) = &mut self.startup_log_viewer {
                    viewer.scroll_offset = 0;
                }
            }
            Some(Action::OpenStartupCommandLogFile) => {
                self.open_selected_startup_command_log();
            }
            Some(Action::OpenStartupCommandLogFolder) => {
                self.open_selected_startup_command_log_folder();
            }
            _ => {}
        }
    }

    pub(super) fn handle_startup_command_input_key(&mut self, key: KeyEvent) {
        if let Some(Action::ExitCommitInput) = self.bindings.lookup(&key, BindingScope::CommitInput)
        {
            self.input_target = InputTarget::None;
            return;
        }
        if let Some(input) = match &mut self.prompt {
            PromptState::ConfigureStartupCommand { input, .. }
            | PromptState::ConfigureProjectEnv { input, .. }
            | PromptState::ConfigureGlobalEnv { input, .. } => Some(input),
            _ => None,
        } {
            if matches!(
                self.bindings.lookup(&key, BindingScope::CommitInput),
                Some(Action::ClearTextField)
            ) {
                input.clear();
            } else {
                input.handle_key(key);
            }
        } else {
            self.input_target = InputTarget::None;
        }
    }

    fn handle_startup_logs_search_key(&mut self, key: KeyEvent, action: Option<Action>) -> bool {
        let PromptState::StartupCommandLogs(prompt) = &mut self.prompt else {
            return false;
        };
        let mut select_after_filter = None;
        let handled = match action {
            Some(Action::CloseOverlay) => {
                // Clearing the query restores the full list while its
                // absolute entry selection remains valid.
                exit_search_clearing_filter(&mut prompt.searching, &mut prompt.filter);
                true
            }
            Some(Action::SearchToggle) => {
                prompt.searching = false;
                true
            }
            _ => {
                let before = prompt.filter.text.clone();
                if prompt.filter.handle_key(key) {
                    if prompt.filter.text != before {
                        select_after_filter = Self::startup_command_log_filtered_indices(prompt)
                            .first()
                            .copied();
                    }
                    true
                } else {
                    false
                }
            }
        };
        if let Some(index) = select_after_filter {
            self.select_startup_command_log(index);
        }
        handled
    }

    fn move_startup_command_log_selection(&mut self, direction: ScrollDirection) {
        let PromptState::StartupCommandLogs(prompt) = &mut self.prompt else {
            return;
        };
        let visible = Self::startup_command_log_filtered_indices(prompt);
        let visual = Self::startup_command_log_selected_visual_index(prompt, &visible).unwrap_or(0);
        let next = if direction == ScrollDirection::Down {
            visible.get(visual + 1).copied()
        } else if visual > 0 {
            visible.get(visual - 1).copied()
        } else {
            None
        };
        if let Some(selected) = next {
            self.select_startup_command_log(selected);
        }
    }

    pub(super) fn close_startup_command_logs(&mut self) {
        let return_to = match &mut self.prompt {
            PromptState::StartupCommandLogs(prompt) => prompt.return_to.take(),
            _ => None,
        };
        self.prompt = PromptState::None;
        self.startup_log_selection = None;
        self.return_to_project_actions(return_to);
    }

    fn apply_startup_logs_action(
        &mut self,
        action: Option<Action>,
        key: KeyEvent,
        body: Option<Rect>,
        page: i16,
    ) {
        let PromptState::StartupCommandLogs(prompt) = &mut self.prompt else {
            return;
        };
        if !prompt.searching
            && key.code == KeyCode::Char(' ')
            && prompt.focus == StartupCommandLogFocus::Close
        {
            self.close_startup_command_logs();
            return;
        }
        match action {
            Some(Action::CloseOverlay) => self.close_startup_command_logs(),
            Some(Action::ToggleSelection) => {
                prompt.focus = next_focus(
                    &StartupCommandLogFocus::RING,
                    prompt.focus,
                    focus_move_step(key),
                );
            }
            Some(Action::SearchToggle) => prompt.searching = true,
            Some(Action::MoveDown) => {
                self.move_startup_command_log_selection(ScrollDirection::Down);
            }
            Some(Action::MoveUp) => self.move_startup_command_log_selection(ScrollDirection::Up),
            Some(Action::ScrollPageDown) => scroll_startup_command_log(prompt, body, page),
            Some(Action::ScrollPageUp) => scroll_startup_command_log(prompt, body, -page),
            Some(Action::ScrollLineDown) => scroll_startup_command_log(prompt, body, 1),
            Some(Action::ScrollLineUp) => scroll_startup_command_log(prompt, body, -1),
            Some(Action::OpenEntry | Action::Confirm) => match prompt.focus {
                StartupCommandLogFocus::List => self.promote_startup_command_log_to_fullscreen(),
                StartupCommandLogFocus::Close => self.close_startup_command_logs(),
            },
            Some(Action::OpenStartupCommandLogFile) => self.open_selected_startup_command_log(),
            Some(Action::OpenStartupCommandLogFolder) => {
                self.open_selected_startup_command_log_folder();
            }
            _ => {}
        }
    }

    pub(super) fn handle_startup_logs_prompt_key(&mut self, key: KeyEvent) -> Option<bool> {
        let PromptState::StartupCommandLogs(prompt) = &self.prompt else {
            return None;
        };

        let palette_action = self.bindings.lookup(&key, BindingScope::Palette);
        let dialog_action = self.bindings.lookup(&key, BindingScope::Dialog);
        let center_action = self.bindings.lookup(&key, BindingScope::Center);
        let help_action = self.bindings.lookup(&key, BindingScope::Help);
        let startup_logs_action = self.bindings.lookup(&key, BindingScope::StartupCommandLogs);
        let searching = prompt.searching;
        let body = match self.overlay_layout.active {
            OverlayMouseLayout::StartupCommandLogs { body, .. } if body.height > 0 => Some(body),
            _ => None,
        };
        let page = body.map_or(10, |body| body.height.max(1)).cast_signed();

        // Search owns text and caret keys; unconsumed navigation continues
        // through the picker ladder below against the filtered entries.
        if searching
            && self.handle_startup_logs_search_key(key, startup_logs_action.or(dialog_action))
        {
            return Some(false);
        }

        self.apply_startup_logs_action(
            startup_logs_action
                .or(palette_action)
                .or(dialog_action)
                .or(center_action)
                .or(help_action),
            key,
            body,
            page,
        );

        Some(false)
    }

    /// Land the caret in the startup-log filter. Its field carries no prefix.
    pub(super) fn set_startup_command_logs_filter_cursor_from_mouse(&mut self, column: u16) {
        let OverlayMouseLayout::StartupCommandLogs {
            input: Some(input_area),
            ..
        } = self.overlay_layout.active
        else {
            return;
        };
        if let PromptState::StartupCommandLogs(prompt) = &mut self.prompt {
            prompt.filter.cursor = cursor_from_single_line_click(
                &prompt.filter.text,
                prompt.filter.cursor,
                input_area,
                0,
                column,
            );
            prompt.searching = true;
            // Search is a mode over the list, not a stop of its own, so a click
            // into the filter leaves focus on the list.
            prompt.focus = StartupCommandLogFocus::List;
        }
    }

    fn set_startup_command_cursor_from_mouse(&mut self, column: u16, row: u16) {
        let OverlayMouseLayout::ConfigureStartupCommand {
            input: input_area, ..
        } = self.overlay_layout.active
        else {
            return;
        };
        if let Some(input) = configure_project_text_input_mut(&mut self.prompt) {
            let display_row = usize::from(row.saturating_sub(input_area.y));
            let display_col = usize::from(column.saturating_sub(input_area.x));
            input.set_cursor_from_display_pos(display_row, display_col);
        }
    }

    pub(super) fn handle_startup_command_logs_mouse(&mut self, mouse: MouseEvent) -> Option<bool> {
        if !matches!(self.prompt, PromptState::StartupCommandLogs(_)) {
            return None;
        }
        let OverlayMouseLayout::StartupCommandLogs { body, .. } = self.overlay_layout.active else {
            return None;
        };

        match mouse.kind {
            MouseEventKind::Down(MouseButton::Left)
            | MouseEventKind::Drag(MouseButton::Left)
            | MouseEventKind::Up(MouseButton::Left)
                if contains_point(body, mouse.column, mouse.row)
                    || self
                        .startup_log_selection
                        .as_ref()
                        .is_some_and(|selection| selection.dragging) =>
            {
                Some(self.handle_startup_log_selection_mouse(mouse))
            }
            MouseEventKind::ScrollUp if contains_point(body, mouse.column, mouse.row) => {
                if let PromptState::StartupCommandLogs(prompt) = &mut self.prompt {
                    scroll_startup_command_log(prompt, Some(body), -wheel_lines::<i16>());
                }
                Some(false)
            }
            MouseEventKind::ScrollDown if contains_point(body, mouse.column, mouse.row) => {
                if let PromptState::StartupCommandLogs(prompt) = &mut self.prompt {
                    scroll_startup_command_log(prompt, Some(body), wheel_lines::<i16>());
                }
                Some(false)
            }
            _ => None,
        }
    }

    pub(super) fn click_startup_command_log_item(&mut self, index: usize) {
        let double_click = self.register_mouse_click(MouseClickTarget::CommandPalette, Some(index));
        if let PromptState::StartupCommandLogs(prompt) = &mut self.prompt {
            prompt.focus = StartupCommandLogFocus::List;
        }
        self.select_startup_command_log_visual_index(index);
        if double_click {
            self.open_selected_startup_command_log();
        }
    }

    pub(super) fn click_startup_command_input(&mut self, mouse: MouseEvent) {
        let double_click = self.register_mouse_click(MouseClickTarget::StartupCommandInput, None);
        self.focus_configure_control(ConfigureFieldFocus::Input);
        self.set_startup_command_cursor_from_mouse(mouse.column, mouse.row);
        if double_click {
            self.input_target = InputTarget::StartupCommand;
        }
    }

    pub(super) fn route_startup_log_mouse(&mut self, mouse: MouseEvent) -> bool {
        if !matches!(self.fullscreen_overlay, FullscreenOverlay::StartupLog) {
            return false;
        }
        let inside_log = self
            .mouse_layout
            .focused_term
            .is_some_and(|rect| contains_point(rect, mouse.column, mouse.row));
        match mouse.kind {
            MouseEventKind::Down(MouseButton::Left)
            | MouseEventKind::Drag(MouseButton::Left)
            | MouseEventKind::Up(MouseButton::Left)
                if inside_log
                    || self
                        .startup_log_selection
                        .as_ref()
                        .is_some_and(|selection| selection.dragging) =>
            {
                self.handle_startup_log_selection_mouse(mouse);
            }
            MouseEventKind::Down(MouseButton::Left) if !inside_log => {
                self.close_top_overlay();
            }
            MouseEventKind::ScrollDown if inside_log => {
                self.startup_log_selection = None;
                self.scroll_startup_log_viewer(wheel_lines::<i16>());
            }
            MouseEventKind::ScrollUp if inside_log => {
                self.startup_log_selection = None;
                self.scroll_startup_log_viewer(-wheel_lines::<i16>());
            }
            _ => {}
        }
        true
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::app::test_support::*;
    use crate::app::{
        SelectionOrigin, StartupLogViewer, TermGridPos, TerminalSelection, TextInput,
    };
    use crate::clipboard::Clipboard;
    use crate::numeric::u32_to_usize;
    use crossterm::event::{KeyCode, KeyModifiers};
    use ratatui::layout::Rect;
    use std::path::PathBuf;

    #[test]
    fn configure_startup_command_edit_mode_keeps_enter_in_input() {
        let mut app = test_app(default_bindings());
        app.prompt = PromptState::ConfigureStartupCommand {
            return_to: None,
            project_id: "project-1".to_string(),
            project_name: "demo".to_string(),
            input: TextInput::with_text("npm install".to_string()).with_multiline(6),
            focus: ConfigureFieldFocus::default(),
        };
        app.input_target = InputTarget::StartupCommand;

        app.handle_key(KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE))
            .unwrap();
        app.handle_key(KeyEvent::new(KeyCode::Char('n'), KeyModifiers::NONE))
            .unwrap();

        match &app.prompt {
            PromptState::ConfigureStartupCommand { input, .. } => {
                assert_eq!(input.text, "npm install\nn");
            }
            other => panic!("expected configure startup command prompt, got {other:?}"),
        }
        assert_eq!(app.input_target, InputTarget::StartupCommand);
    }

    #[test]
    fn configure_startup_command_escape_exits_edit_mode_only() {
        let mut app = test_app(default_bindings());
        app.prompt = PromptState::ConfigureStartupCommand {
            return_to: None,
            project_id: "project-1".to_string(),
            project_name: "demo".to_string(),
            input: TextInput::with_text("npm install".to_string()).with_multiline(6),
            focus: ConfigureFieldFocus::default(),
        };
        app.input_target = InputTarget::StartupCommand;

        app.handle_key(KeyEvent::new(KeyCode::Esc, KeyModifiers::NONE))
            .unwrap();

        assert!(matches!(
            app.prompt,
            PromptState::ConfigureStartupCommand { .. }
        ));
        assert_eq!(app.input_target, InputTarget::None);
    }

    #[test]
    fn configure_startup_command_ctrl_d_clears_input() {
        let mut app = test_app(default_bindings());
        app.prompt = PromptState::ConfigureStartupCommand {
            return_to: None,
            project_id: "project-1".to_string(),
            project_name: "demo".to_string(),
            input: TextInput::with_text("npm install".to_string()).with_multiline(6),
            focus: ConfigureFieldFocus::default(),
        };

        app.handle_key(KeyEvent::new(KeyCode::Char('d'), KeyModifiers::CONTROL))
            .unwrap();

        match &app.prompt {
            PromptState::ConfigureStartupCommand { input, .. } => {
                assert_eq!(input.text, "");
                assert_eq!(input.cursor, 0);
            }
            other => panic!("expected configure startup command prompt, got {other:?}"),
        }
    }

    #[test]
    fn configure_startup_command_double_click_enters_edit_mode() {
        let mut app = test_app(default_bindings());
        app.prompt = PromptState::ConfigureStartupCommand {
            return_to: None,
            project_id: "project-1".to_string(),
            project_name: "demo".to_string(),
            input: TextInput::with_text("npm install\nnpm test".to_string()).with_multiline(6),
            focus: ConfigureFieldFocus::default(),
        };
        install_configure_startup_command_overlay(&mut app);

        app.handle_mouse(mouse(MouseEventKind::Down(MouseButton::Left), 14, 7));
        assert_eq!(app.input_target, InputTarget::None);

        app.handle_mouse(mouse(MouseEventKind::Down(MouseButton::Left), 14, 7));

        assert_eq!(app.input_target, InputTarget::StartupCommand);
        match &app.prompt {
            PromptState::ConfigureStartupCommand { input, .. } => {
                assert!(input.cursor > 0);
            }
            other => panic!("expected configure startup command prompt, got {other:?}"),
        }
    }

    #[test]
    fn configure_startup_command_empty_non_editing_shows_themed_placeholder() {
        use ratatui::Terminal;
        use ratatui::backend::TestBackend;

        let mut app = test_app(default_bindings());
        app.prompt = PromptState::ConfigureStartupCommand {
            return_to: None,
            project_id: "project-1".to_string(),
            project_name: "demo".to_string(),
            input: TextInput::new()
                .with_multiline(6)
                .with_placeholder("Enter startup command..."),
            focus: ConfigureFieldFocus::default(),
        };
        app.input_target = InputTarget::None;

        let backend = TestBackend::new(100, 30);
        let mut terminal = Terminal::new(backend).expect("terminal");
        terminal
            .draw(|frame| app.render(frame))
            .expect("render frame");

        let buffer = terminal.backend().buffer();
        let rendered: String = buffer
            .content
            .iter()
            .map(ratatui::buffer::Cell::symbol)
            .collect();
        assert!(
            rendered.contains("Enter startup command..."),
            "expected placeholder in non-editing mode, got: {rendered}"
        );

        let OverlayMouseLayout::ConfigureStartupCommand { input, .. } = app.overlay_layout.active
        else {
            panic!("expected configure startup command overlay layout");
        };
        let placeholder_cell = (input.y..input.y + input.height)
            .flat_map(|y| (input.x..input.x + input.width).map(move |x| (x, y)))
            .find_map(|pos| {
                let cell = buffer.cell(pos)?;
                (cell.symbol() == "E").then_some(cell)
            })
            .expect("placeholder first cell");
        assert_eq!(placeholder_cell.fg, app.theme.hint_desc_fg);
    }

    /// The startup-log viewer handles its own mouse events and returns before
    /// the windowed arm, so it never had the bug. Pin that.
    #[test]
    fn click_inside_maximized_startup_log_starts_no_resize_drag() {
        let mut app = test_app(default_bindings());
        let mut terminal = test_terminal();
        draw_frame(&mut app, &mut terminal);
        let divider = app.mouse_layout.left.x + app.mouse_layout.left.width.saturating_sub(1);

        app.fullscreen_overlay = FullscreenOverlay::StartupLog;
        draw_frame(&mut app, &mut terminal);

        let term = app
            .mouse_layout
            .focused_term
            .expect("the maximized startup log records its body area");
        let row = term.y + term.height / 2;

        app.handle_mouse(mouse(MouseEventKind::Down(MouseButton::Left), divider, row));

        assert!(
            app.mouse_drag.is_none(),
            "a click inside the maximized startup log must not grab an invisible pane divider"
        );
        assert_eq!(app.fullscreen_overlay, FullscreenOverlay::StartupLog);
    }

    #[test]
    fn startup_command_logs_click_outside_closes_modal() {
        use ratatui::Terminal;
        use ratatui::backend::TestBackend;

        let mut app = test_app(default_bindings());
        app.prompt = PromptState::StartupCommandLogs(startup_command_logs_prompt());
        // This modal's outside-click dismissal is no longer hand-rolled in
        // `handle_prompt_mouse`; it comes from the shared engine, which reads
        // the modal rect RECORDED DURING RENDER. So this test has to render:
        // `install_startup_command_logs_overlay` alone leaves no rect and the
        // engine (correctly) fails closed.
        let backend = TestBackend::new(120, 40);
        let mut terminal = Terminal::new(backend).expect("terminal");
        terminal
            .draw(|frame| app.render(frame))
            .expect("render frame");

        app.handle_mouse(mouse(MouseEventKind::Down(MouseButton::Left), 0, 0));

        assert!(matches!(app.prompt, PromptState::None));
    }

    #[test]
    fn startup_command_logs_click_inside_does_not_close_modal() {
        use ratatui::Terminal;
        use ratatui::backend::TestBackend;

        let mut app = test_app(default_bindings());
        app.prompt = PromptState::StartupCommandLogs(startup_command_logs_prompt());
        // Renders for the same reason as the outside-click test above: without a
        // recorded rect the dismissal engine cannot fire at all, so an
        // install-only fixture would prove nothing about a click INSIDE.
        let backend = TestBackend::new(120, 40);
        let mut terminal = Terminal::new(backend).expect("terminal");
        terminal
            .draw(|frame| app.render(frame))
            .expect("render frame");
        let rect = app
            .overlay_layout
            .frame
            .get()
            .expect("the rendered modal records its outer rect");

        app.handle_mouse(mouse(
            MouseEventKind::Down(MouseButton::Left),
            rect.x + 1,
            rect.y + 1,
        ));

        assert!(matches!(app.prompt, PromptState::StartupCommandLogs(_)));
    }

    #[test]
    fn startup_command_logs_scroll_wheel_moves_output() {
        let mut app = test_app(default_bindings());
        app.prompt = PromptState::StartupCommandLogs(startup_command_logs_prompt());
        install_startup_command_logs_overlay(&mut app, 1);

        app.handle_mouse(mouse(MouseEventKind::ScrollDown, 45, 6));

        match &app.prompt {
            PromptState::StartupCommandLogs(prompt) => assert_eq!(prompt.scroll_offset, 3),
            other => panic!("expected startup logs prompt, got {other:?}"),
        }
    }

    #[test]
    fn startup_command_logs_scroll_clamps_at_end() {
        let mut app = test_app(default_bindings());
        app.prompt = PromptState::StartupCommandLogs(startup_command_logs_prompt());
        install_startup_command_logs_overlay(&mut app, 1);

        for _ in 0..20 {
            app.handle_mouse(mouse(MouseEventKind::ScrollDown, 45, 6));
        }

        match &app.prompt {
            PromptState::StartupCommandLogs(prompt) => assert_eq!(prompt.scroll_offset, 18),
            other => panic!("expected startup logs prompt, got {other:?}"),
        }
    }

    #[test]
    fn startup_command_logs_page_scroll_uses_output_height() {
        let mut app = test_app(default_bindings());
        app.prompt = PromptState::StartupCommandLogs(startup_command_logs_prompt());
        install_startup_command_logs_overlay(&mut app, 1);

        app.handle_key(KeyEvent::new(KeyCode::PageDown, KeyModifiers::NONE))
            .unwrap();

        match &app.prompt {
            PromptState::StartupCommandLogs(prompt) => assert_eq!(prompt.scroll_offset, 12),
            other => panic!("expected startup logs prompt, got {other:?}"),
        }
    }

    #[test]
    fn startup_command_logs_close_button_closes_modal() {
        let mut app = test_app(default_bindings());
        app.prompt = PromptState::StartupCommandLogs(startup_command_logs_prompt());
        install_startup_command_logs_overlay(&mut app, 1);

        app.handle_mouse(mouse(MouseEventKind::Down(MouseButton::Left), 45, 19));
        app.handle_mouse(mouse(MouseEventKind::Up(MouseButton::Left), 45, 19));

        assert!(matches!(app.prompt, PromptState::None));
    }

    #[test]
    fn startup_command_logs_drag_selection_copies_text() {
        let mut app = test_app(default_bindings());
        app.clipboard = Clipboard::from_fn(|_| Ok(()));
        app.prompt = PromptState::StartupCommandLogs(startup_command_logs_prompt());
        install_startup_command_logs_overlay(&mut app, 2);

        app.handle_mouse(mouse(MouseEventKind::Down(MouseButton::Left), 44, 5));
        app.handle_mouse(mouse(MouseEventKind::Drag(MouseButton::Left), 52, 5));
        app.handle_mouse(mouse(MouseEventKind::Up(MouseButton::Left), 52, 5));
        drain_until(
            &mut app,
            "startup command log clipboard copy status",
            |app| app.status.text() == "Startup command log text copied to clipboard.",
        );

        assert_eq!(app.status.tone(), crate::statusline::StatusTone::Info);
        assert_eq!(
            app.status.text(),
            "Startup command log text copied to clipboard."
        );
    }

    #[test]
    fn startup_command_logs_single_click_output_does_not_crash() {
        use ratatui::Terminal;
        use ratatui::backend::TestBackend;

        let mut app = test_app(default_bindings());
        app.prompt = PromptState::StartupCommandLogs(startup_command_logs_prompt());

        let backend = TestBackend::new(120, 24);
        let mut terminal = Terminal::new(backend).expect("terminal");
        terminal
            .draw(|frame| app.render(frame))
            .expect("render frame");

        let body = match app.overlay_layout.active {
            OverlayMouseLayout::StartupCommandLogs { body, .. } => body,
            other => panic!("expected startup logs overlay, got {other:?}"),
        };
        let x = body.x;
        let y = body.y;

        app.handle_mouse(mouse(MouseEventKind::Down(MouseButton::Left), x, y));
        terminal
            .draw(|frame| app.render(frame))
            .expect("render frame after down");
        app.handle_mouse(mouse(MouseEventKind::Up(MouseButton::Left), x, y));
        terminal
            .draw(|frame| app.render(frame))
            .expect("render frame after up");

        assert!(matches!(app.prompt, PromptState::StartupCommandLogs(_)));
        assert!(app.startup_log_selection.is_none());
    }

    #[test]
    fn startup_command_logs_prompt_disables_raw_input_routing() {
        let mut app = test_app(default_bindings());
        app.input_target = InputTarget::Agent;
        app.prompt = PromptState::StartupCommandLogs(startup_command_logs_prompt());

        assert!(!app.should_poll_raw_input());
    }

    #[test]
    fn startup_command_logs_single_click_run_does_not_crash() {
        use ratatui::Terminal;
        use ratatui::backend::TestBackend;

        let mut app = test_app(default_bindings());
        app.prompt = PromptState::StartupCommandLogs(startup_command_logs_prompt());

        let backend = TestBackend::new(120, 24);
        let mut terminal = Terminal::new(backend).expect("terminal");
        terminal
            .draw(|frame| app.render(frame))
            .expect("render frame");

        let list = match app.overlay_layout.active {
            OverlayMouseLayout::StartupCommandLogs { list, .. } => list,
            other => panic!("expected startup logs overlay, got {other:?}"),
        };
        let x = list.x;
        let y = list.y;

        app.handle_mouse(mouse(MouseEventKind::Down(MouseButton::Left), x, y));
        terminal
            .draw(|frame| app.render(frame))
            .expect("render frame after row click");

        assert!(matches!(app.prompt, PromptState::StartupCommandLogs(_)));
    }

    #[test]
    fn startup_command_logs_slash_filters_runs() {
        let mut app = test_app(default_bindings());
        app.prompt = PromptState::StartupCommandLogs(startup_command_logs_prompt());
        install_startup_command_logs_overlay(&mut app, 2);

        app.handle_key(KeyEvent::new(KeyCode::Char('/'), KeyModifiers::NONE))
            .unwrap();
        for ch in "install".chars() {
            app.handle_key(KeyEvent::new(KeyCode::Char(ch), KeyModifiers::NONE))
                .unwrap();
        }

        match &app.prompt {
            PromptState::StartupCommandLogs(prompt) => {
                assert!(prompt.searching);
                assert_eq!(prompt.filter.text, "install");
                assert_eq!(prompt.selected, 1);
            }
            other => panic!("expected startup logs prompt, got {other:?}"),
        }
    }

    /// The journey now lands in the PICKER, on the newest run, with that run's
    /// output already showing. "See the last log" is satisfied by what is on
    /// screen the moment it opens; "choose an older" by the rows beside it.
    #[test]
    fn read_startup_command_logs_opens_the_picker_on_the_newest_run() {
        let mut app = test_app(default_bindings());
        let (older, newer) = seed_two_startup_runs(&app);

        app.open_startup_command_logs().expect("open logs");
        drain_until(&mut app, "startup command logs picker to open", |app| {
            matches!(app.prompt, PromptState::StartupCommandLogs(_))
        });

        let prompt = startup_logs_prompt(&app);
        assert_eq!(
            prompt
                .entries
                .iter()
                .map(|entry| entry.display_name.clone())
                .collect::<Vec<_>>(),
            vec![newer, older],
            "every run is reachable, newest first"
        );
        assert_eq!(prompt.selected, 0, "and the newest starts selected");
        assert_eq!(prompt.content, "new log", "with its output already shown");
        let session = app.selected_session().expect("selected agent");
        assert_eq!(
            prompt.scope_label,
            dux_core::prose::Prose::new()
                .text("agent ")
                .quoted(session.display_label())
                .text(" in project ")
                .quoted(app.engine.project_name_for_session(session)),
            "the picker's label holds the agent and the project as names"
        );
        assert_eq!(
            app.fullscreen_overlay,
            FullscreenOverlay::None,
            "the fullscreen viewer is now a promotion, not the landing surface"
        );
    }

    /// A full view opening and listing its own runs is the big and unmistakable
    /// change, so the success says nothing and its spinner still goes.
    #[test]
    fn opening_the_startup_command_logs_announces_nothing() {
        let mut app = test_app(default_bindings());
        let _ = seed_two_startup_runs(&app);
        app.open_startup_command_logs().expect("open logs");
        drain_until(&mut app, "startup command logs picker to open", |app| {
            matches!(app.prompt, PromptState::StartupCommandLogs(_))
        });

        assert!(
            app.status.most_recent_tui().is_none(),
            "the open announced itself, or left its spinner up"
        );
    }

    /// A full view leaving the screen is the big and unmistakable change, so
    /// closing the viewer outright says nothing.
    #[test]
    fn closing_the_startup_command_log_viewer_announces_nothing() {
        let mut app = test_app(default_bindings());
        let before = app.status.most_recent_tui().map(|(_, text)| text);
        app.startup_log_viewer = Some(StartupLogViewer {
            scope_label: dux_core::prose::Prose::new()
                .text("project ")
                .quoted("demo"),
            path: Some(PathBuf::from("/tmp/viewer.log")),
            display_name: "viewer.log".to_string(),
            content: String::new(),
            scroll_offset: 0,
            wrap_width: 0,
            wrapped: Vec::new(),
            search: TextInput::new(),
            searching: false,
            return_to: None,
        });
        app.fullscreen_overlay = FullscreenOverlay::StartupLog;

        assert!(app.close_top_overlay());

        assert!(app.startup_log_viewer.is_none());
        assert_eq!(
            app.status.most_recent_tui().map(|(_, text)| text),
            before,
            "closing the viewer announced itself"
        );
    }

    #[test]
    fn startup_log_fullscreen_search_scrolls_to_match() {
        let mut app = test_app(default_bindings());
        app.startup_log_viewer = Some(crate::app::StartupLogViewer {
            scope_label: dux_core::prose::Prose::new()
                .text("project ")
                .quoted("demo"),
            path: None,
            display_name: "startup.log".to_string(),
            content: (0..30)
                .map(|line| {
                    if line == 20 {
                        "needle line".to_string()
                    } else {
                        format!("ordinary line {line}")
                    }
                })
                .collect::<Vec<_>>()
                .join("\n"),
            scroll_offset: 0,
            wrap_width: 0,
            wrapped: Vec::new(),
            search: TextInput::new(),
            searching: false,
            return_to: None,
        });
        app.fullscreen_overlay = FullscreenOverlay::StartupLog;
        app.mouse_layout.focused_term = Some(Rect::new(0, 0, 80, 10));

        app.handle_key(KeyEvent::new(KeyCode::Char('/'), KeyModifiers::NONE))
            .unwrap();
        for ch in "needle".chars() {
            app.handle_key(KeyEvent::new(KeyCode::Char(ch), KeyModifiers::NONE))
                .unwrap();
        }

        let viewer = app.startup_log_viewer.as_ref().expect("log viewer");
        assert!(viewer.searching);
        assert_eq!(viewer.search.text, "needle");
        assert_eq!(viewer.scroll_offset, 20);
    }

    /// Everything the startup-log viewer remembers is an index into text wrapped
    /// at one width, so a width change has to retire the selection and rebase the
    /// search scroll rather than let both name different text.
    #[test]
    fn a_startup_log_width_change_drops_the_selection_and_rebases_the_search() {
        // One long logical line before the needle, so re-wrapping genuinely moves
        // the needle's VISUAL index: at width 20 it wraps into five rows, at
        // width 80 into two.
        let long = "x".repeat(90);
        let tail = (0..30)
            .map(|n| format!("tail {n}"))
            .collect::<Vec<_>>()
            .join("\n");
        let content = format!("{long}\nneedle line\n{tail}");
        let mut app = test_app(default_bindings());
        app.startup_log_viewer = Some(crate::app::StartupLogViewer {
            scope_label: dux_core::prose::Prose::new()
                .text("project ")
                .quoted("demo"),
            path: None,
            display_name: "startup.log".to_string(),
            content,
            scroll_offset: 0,
            wrap_width: 0,
            wrapped: Vec::new(),
            search: TextInput::new(),
            searching: false,
            return_to: None,
        });
        app.fullscreen_overlay = FullscreenOverlay::StartupLog;
        let area = Rect::new(0, 0, 20, 4);
        app.mouse_layout.focused_term = Some(area);

        // First reconcile only records the width; nothing has been stamped yet.
        app.reconcile_startup_log_viewer_width(area);
        assert_eq!(
            app.startup_log_viewer.as_ref().expect("viewer").wrap_width,
            20
        );

        app.handle_key(KeyEvent::new(KeyCode::Char('/'), KeyModifiers::NONE))
            .unwrap();
        for ch in "needle".chars() {
            app.handle_key(KeyEvent::new(KeyCode::Char(ch), KeyModifiers::NONE))
                .unwrap();
        }
        let narrow_offset = app
            .startup_log_viewer
            .as_ref()
            .expect("viewer")
            .scroll_offset;
        assert_eq!(
            startup_command_log_visual_lines(
                &app.startup_log_viewer.as_ref().expect("viewer").content,
                20
            )[u32_to_usize(narrow_offset)],
            "needle line",
            "test premise: the recorded offset names the match at this width"
        );

        app.startup_log_selection = Some(TerminalSelection {
            anchor: TermGridPos {
                row: u16::try_from(narrow_offset).expect("a row of the grid"),
                col: 0,
            },
            end: TermGridPos {
                row: u16::try_from(narrow_offset).expect("a row of the grid"),
                col: 5,
            },
            dragging: false,
            origin: SelectionOrigin::default(),
            part: crate::app::CenterPart::Main,
        });

        let area = Rect::new(0, 0, 80, 4);
        app.mouse_layout.focused_term = Some(area);
        app.reconcile_startup_log_viewer_width(area);

        let viewer = app.startup_log_viewer.as_ref().expect("viewer");
        assert_eq!(viewer.wrap_width, 80);
        assert!(
            app.startup_log_selection.is_none(),
            "a stamped selection must be dropped when the wrap width moves"
        );
        assert_ne!(
            viewer.scroll_offset, narrow_offset,
            "test premise: the match sits at a different visual row once rewrapped"
        );
        assert_eq!(
            startup_command_log_visual_lines(&viewer.content, 80)
                [u32_to_usize(viewer.scroll_offset)],
            "needle line",
            "the search offset must still name the match, not the text that \
             rewrapped into its old row"
        );
    }

    /// The rebase belongs to the SEARCH, not to the width change. A user who
    /// searched and then scrolled somewhere else has overridden the search's
    /// position, so a resize clamps their offset and must not snap the view
    /// back to the match.
    #[test]
    fn a_startup_log_width_change_does_not_override_a_manual_scroll() {
        let long = "x".repeat(90);
        let tail = (0..30)
            .map(|n| format!("tail {n}"))
            .collect::<Vec<_>>()
            .join("\n");
        let content = format!("{long}\nneedle line\n{tail}");
        let mut app = test_app(default_bindings());
        app.startup_log_viewer = Some(crate::app::StartupLogViewer {
            scope_label: dux_core::prose::Prose::new()
                .text("project ")
                .quoted("demo"),
            path: None,
            display_name: "startup.log".to_string(),
            content,
            scroll_offset: 0,
            wrap_width: 0,
            wrapped: Vec::new(),
            search: TextInput::new(),
            searching: false,
            return_to: None,
        });
        app.fullscreen_overlay = FullscreenOverlay::StartupLog;
        let area = Rect::new(0, 0, 20, 4);
        app.mouse_layout.focused_term = Some(area);
        app.reconcile_startup_log_viewer_width(area);

        app.handle_key(KeyEvent::new(KeyCode::Char('/'), KeyModifiers::NONE))
            .unwrap();
        for ch in "needle".chars() {
            app.handle_key(KeyEvent::new(KeyCode::Char(ch), KeyModifiers::NONE))
                .unwrap();
        }
        let search_offset = app
            .startup_log_viewer
            .as_ref()
            .expect("viewer")
            .scroll_offset;
        assert_eq!(
            startup_command_log_visual_lines(
                &app.startup_log_viewer.as_ref().expect("viewer").content,
                20
            )[u32_to_usize(search_offset)],
            "needle line",
            "test premise: the search must have parked the view on the match"
        );

        // The user scrolls away from the match, past what the new width can
        // hold, so the clamp genuinely has something to do.
        app.startup_log_viewer
            .as_mut()
            .expect("viewer")
            .scroll_offset = 32;

        let area = Rect::new(0, 0, 80, 4);
        app.mouse_layout.focused_term = Some(area);
        app.reconcile_startup_log_viewer_width(area);

        let viewer = app.startup_log_viewer.as_ref().expect("viewer");
        let wide_lines = startup_command_log_visual_lines(&viewer.content, 80);
        let wide_max_scroll = u32::try_from(wide_lines.len())
            .unwrap_or(u32::MAX)
            .saturating_sub(4);
        assert_eq!(
            viewer.scroll_offset, wide_max_scroll,
            "a manually scrolled offset is clamped to the new wrap, not rebased"
        );
        let wide_match = wide_lines
            .iter()
            .position(|line| line == "needle line")
            .expect("match at the wide width");
        assert_ne!(
            u32_to_usize(viewer.scroll_offset),
            wide_match,
            "test premise: the clamped offset must differ from the match's row \
             or this proves nothing"
        );
    }

    /// The PICKER half of the same rule: the `StartupCommandLogs` prompt keeps a
    /// scroll offset and a body selection that are indices into text wrapped at
    /// one width, so a width change must clamp the one and retire the other.
    #[test]
    fn a_startup_log_picker_width_change_clamps_the_scroll_and_drops_the_selection() {
        // Lines long enough that rewrapping genuinely changes the visual line
        // count: 30 columns wrap into two rows at width 20 and one at width 80.
        let content = (0..40)
            .map(|_| "y".repeat(30))
            .collect::<Vec<_>>()
            .join("\n");
        let mut app = test_app(default_bindings());
        app.prompt = PromptState::StartupCommandLogs(StartupCommandLogPrompt {
            return_to: None,
            scope_label: dux_core::prose::Prose::new()
                .text("project ")
                .quoted("demo"),
            entries: Vec::new(),
            selected: 0,
            filter: TextInput::new(),
            searching: false,
            content,
            scroll_offset: 0,
            wrap_width: 0,
            wrapped: Vec::new(),
            focus: StartupCommandLogFocus::List,
        });
        let layout = |body: Rect| OverlayMouseLayout::StartupCommandLogs {
            input: None,
            list: Rect::new(0, 0, 20, 4),
            body,
            items: 0,
            offset: 0,
            close_button: Rect::new(0, 20, 10, 1),
        };
        let body = Rect::new(0, 4, 20, 10);
        app.overlay_layout.active = layout(body);

        // First reconcile only records the width; nothing has been stamped yet.
        app.reconcile_startup_command_log_width(body);
        let PromptState::StartupCommandLogs(prompt) = &mut app.prompt else {
            panic!("prompt must survive the reconcile");
        };
        assert_eq!(prompt.wrap_width, 20);

        // A scroll and a selection recorded against the narrow wrap: 80 visual
        // lines minus the 10-row body leaves room for offset 35.
        prompt.scroll_offset = 35;
        app.startup_log_selection = Some(TerminalSelection {
            anchor: TermGridPos { row: 35, col: 0 },
            end: TermGridPos { row: 35, col: 5 },
            dragging: false,
            origin: SelectionOrigin::default(),
            part: crate::app::CenterPart::Main,
        });

        let body = Rect::new(0, 4, 80, 10);
        app.overlay_layout.active = layout(body);
        app.reconcile_startup_command_log_width(body);

        let PromptState::StartupCommandLogs(prompt) = &app.prompt else {
            panic!("prompt must survive the reconcile");
        };
        assert_eq!(prompt.wrap_width, 80);
        assert_eq!(
            prompt.scroll_offset, 30,
            "40 visual lines minus the 10-row body caps the scroll at 30"
        );
        assert!(
            app.startup_log_selection.is_none(),
            "a stamped body selection must be dropped when the wrap width moves"
        );
    }

    /// The FULLSCREEN half of the same rule: the viewer's body selection is an
    /// index into text wrapped at the body's width, so a width change drops it
    /// just as the picker drops its own.
    #[test]
    fn a_startup_log_fullscreen_width_change_drops_the_body_selection() {
        // Lines long enough that rewrapping genuinely changes the visual line
        // count: 30 columns wrap into two rows at width 20 and one at width 80.
        let content = (0..40)
            .map(|_| "y".repeat(30))
            .collect::<Vec<_>>()
            .join("\n");
        let mut app = test_app(default_bindings());
        app.startup_log_viewer = Some(crate::app::StartupLogViewer {
            scope_label: dux_core::prose::Prose::new()
                .text("project ")
                .quoted("demo"),
            path: None,
            display_name: "startup.log".to_string(),
            content,
            scroll_offset: 0,
            wrap_width: 0,
            wrapped: Vec::new(),
            search: TextInput::new(),
            searching: false,
            return_to: None,
        });
        app.fullscreen_overlay = FullscreenOverlay::StartupLog;
        let area = Rect::new(0, 0, 20, 6);
        app.mouse_layout.focused_term = Some(area);

        // First reconcile only records the width; nothing has been stamped yet.
        app.reconcile_startup_log_viewer_width(area);
        let viewer = app.startup_log_viewer.as_ref().expect("viewer");
        assert_eq!(viewer.wrap_width, 20);

        // A selection recorded against the narrow wrap.
        app.startup_log_selection = Some(TerminalSelection {
            anchor: TermGridPos { row: 35, col: 0 },
            end: TermGridPos { row: 36, col: 5 },
            dragging: false,
            origin: SelectionOrigin::default(),
            part: crate::app::CenterPart::Main,
        });

        let area = Rect::new(0, 0, 80, 6);
        app.mouse_layout.focused_term = Some(area);
        app.reconcile_startup_log_viewer_width(area);

        let viewer = app.startup_log_viewer.as_ref().expect("viewer");
        assert_eq!(viewer.wrap_width, 80);
        assert!(
            app.startup_log_selection.is_none(),
            "a stamped body selection must be dropped when the wrap width moves"
        );
    }

    /// The first frame drawn after a resize of the fullscreen startup log shows
    /// no highlight from a selection made at the old width.
    #[test]
    fn a_resized_fullscreen_startup_log_draws_no_highlight_from_the_old_width() {
        let mut app = test_app(default_bindings());
        app.startup_log_viewer = Some(crate::app::StartupLogViewer {
            scope_label: dux_core::prose::Prose::new()
                .text("project ")
                .quoted("demo"),
            path: None,
            display_name: "startup.log".to_string(),
            content: (0..40)
                .map(|index| format!("line {index:02}"))
                .collect::<Vec<_>>()
                .join("\n"),
            scroll_offset: 0,
            wrap_width: 0,
            wrapped: Vec::new(),
            search: TextInput::new(),
            searching: false,
            return_to: None,
        });
        app.fullscreen_overlay = FullscreenOverlay::StartupLog;
        render_at(&mut app, 120, 24);
        app.startup_log_selection = Some(startup_log_test_selection());
        let before = render_at(&mut app, 120, 24);
        let body = app.mouse_layout.focused_term.expect("log body");
        assert!(
            startup_log_highlighted(&app, &before, body),
            "test premise: the selection is drawn before the resize"
        );

        let after = render_at(&mut app, 100, 24);
        let body = app.mouse_layout.focused_term.expect("log body");
        assert!(
            !startup_log_highlighted(&app, &after, body),
            "the first frame at the new width draws no old highlight"
        );
    }

    /// The picker's output body follows the same rule as the fullscreen log.
    #[test]
    fn a_resized_startup_log_picker_draws_no_highlight_from_the_old_width() {
        let mut app = test_app(default_bindings());
        app.prompt = PromptState::StartupCommandLogs(StartupCommandLogPrompt {
            return_to: None,
            scope_label: dux_core::prose::Prose::new()
                .text("project ")
                .quoted("demo"),
            entries: Vec::new(),
            selected: 0,
            filter: TextInput::new(),
            searching: false,
            content: (0..40)
                .map(|index| format!("line {index:02}"))
                .collect::<Vec<_>>()
                .join("\n"),
            scroll_offset: 0,
            wrap_width: 0,
            wrapped: Vec::new(),
            focus: StartupCommandLogFocus::List,
        });
        let body = |app: &App| match app.overlay_layout.active {
            OverlayMouseLayout::StartupCommandLogs { body, .. } => body,
            ref other => panic!("the picker's layout, got {other:?}"),
        };
        render_at(&mut app, 120, 30);
        app.startup_log_selection = Some(startup_log_test_selection());
        let before = render_at(&mut app, 120, 30);
        assert!(
            startup_log_highlighted(&app, &before, body(&app)),
            "test premise: the selection is drawn before the resize"
        );

        let after = render_at(&mut app, 100, 30);
        assert!(
            !startup_log_highlighted(&app, &after, body(&app)),
            "the first frame at the new width draws no old highlight"
        );
    }

    /// Losing the host's focus mid-drag ends the fullscreen startup log's drag,
    /// since the release lands on whatever window took the focus: the next click
    /// is a fresh one, and outside the log it closes the overlay.
    #[test]
    fn a_host_focus_loss_ends_a_fullscreen_startup_log_drag() {
        let mut app = test_app(default_bindings());
        app.startup_log_viewer = Some(crate::app::StartupLogViewer {
            scope_label: dux_core::prose::Prose::new()
                .text("project ")
                .quoted("demo"),
            path: None,
            display_name: "startup.log".to_string(),
            content: (0..10)
                .map(|index| format!("line {index:02}"))
                .collect::<Vec<_>>()
                .join("\n"),
            scroll_offset: 0,
            wrap_width: 0,
            wrapped: Vec::new(),
            search: TextInput::new(),
            searching: false,
            return_to: None,
        });
        app.fullscreen_overlay = FullscreenOverlay::StartupLog;
        render_at(&mut app, 120, 24);
        let body = app.mouse_layout.focused_term.expect("log body");

        app.handle_mouse(mouse(
            MouseEventKind::Down(MouseButton::Left),
            body.x,
            body.y,
        ));
        app.handle_mouse(mouse(
            MouseEventKind::Drag(MouseButton::Left),
            body.x + 3,
            body.y + 1,
        ));
        assert!(
            app.startup_log_selection
                .as_ref()
                .is_some_and(|selection| selection.dragging)
        );

        app.handle_terminal_event(ratatui::crossterm::event::Event::FocusLost);

        assert!(
            !app.startup_log_selection
                .as_ref()
                .is_some_and(|selection| selection.dragging),
            "a lost focus ends the drag, since its release lands elsewhere"
        );
        app.handle_mouse(mouse(MouseEventKind::Down(MouseButton::Left), 0, 0));
        assert_eq!(
            app.fullscreen_overlay,
            FullscreenOverlay::None,
            "a click outside the log closes it once the drag is over"
        );
        assert!(app.startup_log_viewer.is_none());
    }

    #[test]
    fn startup_log_fullscreen_drag_selection_copies_text() {
        use ratatui::Terminal;
        use ratatui::backend::TestBackend;

        let mut app = test_app(default_bindings());
        app.clipboard = Clipboard::from_fn(|_| Ok(()));
        app.startup_log_viewer = Some(crate::app::StartupLogViewer {
            scope_label: dux_core::prose::Prose::new()
                .text("project ")
                .quoted("demo"),
            path: None,
            display_name: "startup.log".to_string(),
            content: "first line\nsecond line".to_string(),
            scroll_offset: 0,
            wrap_width: 0,
            wrapped: Vec::new(),
            search: TextInput::new(),
            searching: false,
            return_to: None,
        });
        app.fullscreen_overlay = FullscreenOverlay::StartupLog;

        let backend = TestBackend::new(120, 24);
        let mut terminal = Terminal::new(backend).expect("terminal");
        terminal
            .draw(|frame| app.render(frame))
            .expect("render frame");
        let body = app.mouse_layout.focused_term.expect("log body");

        app.handle_mouse(mouse(
            MouseEventKind::Down(MouseButton::Left),
            body.x,
            body.y,
        ));
        app.handle_mouse(mouse(
            MouseEventKind::Drag(MouseButton::Left),
            body.x + 4,
            body.y,
        ));
        terminal
            .draw(|frame| app.render(frame))
            .expect("render frame with selection");
        app.handle_mouse(mouse(
            MouseEventKind::Up(MouseButton::Left),
            body.x + 4,
            body.y,
        ));
        drain_until(
            &mut app,
            "startup command log clipboard copy status",
            |app| app.status.text() == "Startup command log text copied to clipboard.",
        );

        assert_eq!(app.status.tone(), crate::statusline::StatusTone::Info);
        assert_eq!(
            app.status.text(),
            "Startup command log text copied to clipboard."
        );
    }

    /// Rows kept at another width name other text, so a scroll key, the search
    /// and a copy wrap the log at the body's width instead of reading them.
    #[test]
    fn rows_kept_for_another_width_are_not_read_by_a_scroll_key_the_search_or_a_copy() {
        use ratatui::Terminal;
        use ratatui::backend::TestBackend;

        static COPIED: std::sync::Mutex<String> = std::sync::Mutex::new(String::new());
        fn record(text: &str) -> anyhow::Result<()> {
            let mut copied = COPIED
                .lock()
                .map_err(|_| anyhow::anyhow!("the test's clipboard lock is poisoned"))?;
            *copied = text.to_string();
            Ok(())
        }

        // The log fits the body and its match sits at row 5; the rows kept at
        // the other width overflow it and put a match at row 0.
        let content = (0..10)
            .map(|n| {
                if n == 5 {
                    "needle line".to_string()
                } else {
                    format!("line {n}")
                }
            })
            .collect::<Vec<_>>()
            .join("\n");
        let mut app = test_app(default_bindings());
        app.clipboard = Clipboard::from_fn(record);
        app.startup_log_viewer = Some(crate::app::StartupLogViewer {
            scope_label: dux_core::prose::Prose::new()
                .text("project ")
                .quoted("demo"),
            path: None,
            display_name: "startup.log".to_string(),
            content,
            scroll_offset: 0,
            wrap_width: 0,
            wrapped: Vec::new(),
            search: TextInput::new(),
            searching: false,
            return_to: None,
        });
        app.fullscreen_overlay = FullscreenOverlay::StartupLog;
        let mut terminal = Terminal::new(TestBackend::new(120, 24)).expect("terminal");
        terminal
            .draw(|frame| app.render(frame))
            .expect("render frame");
        let body = app.mouse_layout.focused_term.expect("log body");
        assert!(body.height > 10, "test premise: the log fits the body");
        let viewer = app.startup_log_viewer.as_mut().expect("viewer");
        viewer.wrap_width = body.width + 1;
        viewer.wrapped = std::iter::once("kept needle row".to_string())
            .chain((1..40).map(|n| format!("kept row {n}")))
            .collect();

        app.handle_key(KeyEvent::new(KeyCode::Down, KeyModifiers::NONE))
            .unwrap();
        assert_eq!(
            app.startup_log_viewer
                .as_ref()
                .expect("viewer")
                .scroll_offset,
            0,
            "the scroll key measured the log at the body's width, which fits"
        );

        app.handle_key(KeyEvent::new(KeyCode::Char('/'), KeyModifiers::NONE))
            .unwrap();
        for ch in "needle".chars() {
            app.handle_key(KeyEvent::new(KeyCode::Char(ch), KeyModifiers::NONE))
                .unwrap();
        }
        assert_eq!(
            app.startup_log_viewer
                .as_ref()
                .expect("viewer")
                .scroll_offset,
            5,
            "the search found the match in the log at the body's width"
        );

        app.startup_log_selection = Some(TerminalSelection {
            anchor: TermGridPos { row: 0, col: 0 },
            end: TermGridPos {
                row: 0,
                col: body.width.saturating_sub(1),
            },
            dragging: false,
            origin: SelectionOrigin::default(),
            part: crate::app::CenterPart::Main,
        });
        app.copy_startup_log_selection();
        drain_until(
            &mut app,
            "startup command log clipboard copy status",
            |app| app.status.text() == "Startup command log text copied to clipboard.",
        );
        assert_eq!(
            COPIED.lock().expect("the test's clipboard lock").as_str(),
            "line 0",
            "the copy read the log at the body's width"
        );
    }

    /// Selecting another run drops the rows kept for the run before it, so the
    /// frame wraps the new run as itself instead of drawing those rows.
    #[test]
    fn selecting_another_startup_log_run_drops_the_rows_kept_for_the_old_one() {
        let mut app = test_app(default_bindings());
        let log_dir = crate::startup::agent_log_dir(&app.engine.paths, "project-1", "session-1");
        std::fs::create_dir_all(&log_dir).expect("log dir");
        let newest = log_dir.join("20260515T020000Z-new.log");
        let older = log_dir.join("20260515T010000Z-old.log");
        std::fs::write(&newest, "one\ntwo\nthree").expect("newer log");
        std::fs::write(&older, "older output").expect("older log");
        let entry = |path: &std::path::Path| dux_core::startup::StartupCommandLogEntry {
            path: path.to_path_buf(),
            display_name: path
                .file_name()
                .expect("the log's file name")
                .to_string_lossy()
                .into_owned(),
            modified_at: None,
        };
        app.prompt = PromptState::StartupCommandLogs(StartupCommandLogPrompt {
            return_to: None,
            scope_label: dux_core::prose::Prose::new()
                .text("project ")
                .quoted("demo"),
            entries: vec![entry(&newest), entry(&older)],
            selected: 0,
            filter: TextInput::new(),
            searching: false,
            content: "one\ntwo\nthree".to_string(),
            scroll_offset: 0,
            wrap_width: 0,
            wrapped: Vec::new(),
            focus: StartupCommandLogFocus::List,
        });

        let first = screen(&render_at(&mut app, 120, 24));
        assert!(first.contains("two"), "the output is drawn: {first}");
        let PromptState::StartupCommandLogs(prompt) = &mut app.prompt else {
            panic!("expected the startup-log picker");
        };
        prompt.wrapped = vec!["the kept row of the first run".to_string()];

        app.select_startup_command_log(1);
        let PromptState::StartupCommandLogs(prompt) = &app.prompt else {
            panic!("expected the startup-log picker");
        };
        assert!(
            prompt.wrapped.is_empty(),
            "selecting another run drops the rows kept for the run before it"
        );

        drain_until(&mut app, "the older run's output to load", |app| {
            matches!(
                &app.prompt,
                PromptState::StartupCommandLogs(prompt) if prompt.content == "older output"
            )
        });
        let second = screen(&render_at(&mut app, 120, 24));
        assert!(
            second.contains("older output"),
            "the new run is wrapped and drawn: {second}"
        );
        assert!(
            !second.contains("the kept row of the first run"),
            "the rows kept for the run before it are gone: {second}"
        );
    }

    #[test]
    fn startup_command_logs_search_moves_and_escapes_in_one_press() {
        let mut app = test_app(default_bindings());
        let mut prompt = startup_command_logs_prompt();
        prompt.entries.push(crate::startup::StartupCommandLogEntry {
            path: PathBuf::from("/tmp/install-extra.log"),
            display_name: "install-extra.log".to_string(),
            modified_at: None,
        });
        app.prompt = PromptState::StartupCommandLogs(prompt);
        install_startup_command_logs_overlay(&mut app, 3);

        begin_search(&mut app);
        type_text(&mut app, "install");
        let (searching, filter, selected, visible) = startup_logs_state(&app);
        assert!(searching && filter == "install");
        assert_eq!(visible, 2, "the query must narrow the list");
        assert_eq!(selected, 1, "and land on the first match");

        tap(&mut app, KeyCode::Down);
        let (_, _, selected, _) = startup_logs_state(&app);
        assert_eq!(selected, 2, "Down must move through the filtered results");
        tap(&mut app, KeyCode::Up);
        let (_, _, selected, _) = startup_logs_state(&app);
        assert_eq!(selected, 1, "Up must move through the filtered results");

        tap(&mut app, KeyCode::Esc);
        let (searching, filter, _, visible) = startup_logs_state(&app);
        assert!(!searching && filter.is_empty());
        assert_eq!(visible, 3);

        tap(&mut app, KeyCode::Esc);
        assert!(matches!(app.prompt, PromptState::None));
    }

    /// The confirm key reaches the picker's action while the search row is up,
    /// rather than ending the search. The action is the fullscreen promotion,
    /// so what proves arrival is the viewer opening on the run the query had
    /// highlighted.
    #[test]
    fn startup_command_logs_confirm_promotes_the_highlighted_log_while_searching() {
        let mut app = test_app(default_bindings());
        app.prompt = PromptState::StartupCommandLogs(startup_command_logs_prompt());
        install_startup_command_logs_overlay(&mut app, 2);
        begin_search(&mut app);
        type_text(&mut app, "install");
        assert_eq!(
            startup_logs_state(&app).2,
            1,
            "the query highlights the second run"
        );

        tap(&mut app, KeyCode::Enter);

        assert!(
            matches!(app.prompt, PromptState::None),
            "the confirm key reached the picker's action, which closes it"
        );
        let viewer = app.startup_log_viewer.as_ref().expect("promoted viewer");
        assert_eq!(
            viewer.display_name, "install.log",
            "and it promoted the run the query had highlighted, not the first"
        );
    }

    /// The search row's hint names the confirm key as the way to finish, so the
    /// confirm key must finish it, keeping the query. Enter is also a
    /// center-pane binding (focus the agent), which must not shadow the dialog
    /// meaning while the row is up.
    #[test]
    fn startup_log_viewer_search_ends_on_the_confirm_key_it_names() {
        let mut app = startup_log_viewer_app();
        begin_search(&mut app);
        type_text(&mut app, "line 40");
        tap(&mut app, KeyCode::Enter);
        let (searching, query, _) = viewer_state(&app);
        assert!(!searching, "Enter must end the search");
        assert_eq!(query, "line 40", "and keep the query");

        let rebound = crate::keybindings::RuntimeBindings::new(|action| match action {
            Action::Confirm => vec![crokey::KeyCombination::new(
                KeyCode::F(5),
                KeyModifiers::CONTROL | KeyModifiers::ALT,
            )],
            _ => crate::keybindings::BINDING_DEFS
                .iter()
                .find(|d| d.action == action)
                .map_or_default(|d| d.default_keys.to_vec()),
        });
        let mut app = startup_log_viewer_app();
        app.bindings = rebound;
        begin_search(&mut app);
        type_text(&mut app, "line 40");
        app.handle_key(KeyEvent::new(
            KeyCode::F(5),
            KeyModifiers::CONTROL | KeyModifiers::ALT,
        ))
        .expect("handle key");
        let (searching, query, _) = viewer_state(&app);
        assert!(!searching, "the rebound confirm key must end the search");
        assert_eq!(query, "line 40");
    }

    #[test]
    fn startup_log_viewer_search_scrolls_and_escapes_in_one_press() {
        let mut app = startup_log_viewer_app();
        begin_search(&mut app);
        type_text(&mut app, "line 40");
        let (searching, query, scrolled_to_match) = viewer_state(&app);
        assert!(searching && query == "line 40");
        assert!(scrolled_to_match > 0, "the query must jump to its match");

        // The viewer has rows of TEXT, not rows to pick, so "move through the
        // results" is a scroll. They were dead while searching.
        tap(&mut app, KeyCode::Down);
        let (_, _, after_down) = viewer_state(&app);
        assert_eq!(
            after_down,
            scrolled_to_match + 1,
            "Down must scroll while searching"
        );
        tap(&mut app, KeyCode::Up);
        let (_, _, after_up) = viewer_state(&app);
        assert_eq!(
            after_up, scrolled_to_match,
            "Up must scroll while searching"
        );

        tap(&mut app, KeyCode::Esc);
        let (searching, query, _) = viewer_state(&app);
        assert!(!searching, "the first close key leaves search mode");
        assert!(query.is_empty(), "and clears the query in the same press");

        tap(&mut app, KeyCode::Esc);
        assert!(
            app.startup_log_viewer.is_none(),
            "the second close key shuts the viewer"
        );
    }

    /// The caret keys a single-line search field owns and the scroll ladder
    /// both want `Home`/`End`, and while the search row is up the field wins.
    ///
    /// A previous change narrowed both search rows to "plain characters, the
    /// horizontal arrows, Backspace and Delete", which is not the set
    /// `TextInput` actually consumes: `Home`, `End` and the word-erase chord
    /// fell out of it, and `Home` then reached `Action::ScrollToTop` and
    /// scrolled the log out from under the query.
    #[test]
    fn the_log_viewer_search_row_keeps_its_caret_and_word_erase_keys() {
        let mut app = startup_log_viewer_app();
        begin_search(&mut app);
        type_text(&mut app, "line 40");
        let (_, _, scrolled_to_match) = viewer_state(&app);

        let cursor = |app: &App| {
            app.startup_log_viewer
                .as_ref()
                .expect("viewer")
                .search
                .cursor
        };

        tap(&mut app, KeyCode::Home);
        assert_eq!(cursor(&app), 0, "Home belongs to the caret while searching");
        let (_, query, after_home) = viewer_state(&app);
        assert_eq!(query, "line 40", "Home must not touch the query");
        assert_eq!(
            after_home, scrolled_to_match,
            "Home must not reach the scroll ladder while the search row is up"
        );

        tap(&mut app, KeyCode::End);
        assert_eq!(
            cursor(&app),
            "line 40".len(),
            "End belongs to the caret too"
        );

        app.handle_key(KeyEvent::new(KeyCode::Char('w'), KeyModifiers::CONTROL))
            .expect("word erase");
        let (_, query, _) = viewer_state(&app);
        assert_eq!(query, "line ", "the word-erase chord belongs to the field");
    }

    /// The startup-log picker's search row follows the same rule as the
    /// viewer's; the two rows are the same widget.
    #[test]
    fn the_startup_log_picker_search_row_keeps_its_caret_and_word_erase_keys() {
        let mut app = test_app(default_bindings());
        app.prompt = PromptState::StartupCommandLogs(StartupCommandLogPrompt {
            return_to: None,
            scope_label: dux_core::prose::Prose::new().text("demo"),
            entries: Vec::new(),
            selected: 0,
            filter: TextInput::with_text("line 40".to_string()),
            searching: true,
            content: String::new(),
            scroll_offset: 0,
            wrap_width: 0,
            wrapped: Vec::new(),
            focus: StartupCommandLogFocus::List,
        });

        let query = |app: &App| match &app.prompt {
            PromptState::StartupCommandLogs(prompt) => {
                (prompt.filter.text.clone(), prompt.filter.cursor)
            }
            other => panic!("expected the startup-log picker, got {other:?}"),
        };

        tap(&mut app, KeyCode::Home);
        assert_eq!(
            query(&app),
            ("line 40".to_string(), 0),
            "Home belongs to the caret while searching"
        );

        tap(&mut app, KeyCode::End);
        assert_eq!(
            query(&app),
            ("line 40".to_string(), "line 40".len()),
            "End belongs to the caret too"
        );

        app.handle_key(KeyEvent::new(KeyCode::Char('w'), KeyModifiers::CONTROL))
            .expect("word erase");
        assert_eq!(
            query(&app).0,
            "line ",
            "the word-erase chord belongs to the field"
        );
    }

    #[test]
    fn the_startup_log_journey_opens_the_picker_and_the_viewer_is_its_promotion() {
        let mut app = test_app(default_bindings());
        app.apply_reaction(dux_core::engine::EventReaction::StartupLogsArrived {
            scope_label: dux_core::prose::Prose::new()
                .text("project ")
                .quoted("demo"),
            listing: crate::startup::StartupCommandLogListing {
                entries: vec![crate::startup::StartupCommandLogEntry {
                    path: PathBuf::from("/tmp/run.log"),
                    display_name: "run.log".to_string(),
                    modified_at: None,
                }],
                content: "line one\nline two\n".to_string(),
            },
        });
        assert!(
            matches!(app.prompt, PromptState::StartupCommandLogs(_)),
            "the log journey now lands in the picker"
        );
        assert!(
            app.startup_log_viewer.is_none()
                && matches!(app.fullscreen_overlay, FullscreenOverlay::None),
            "and the fullscreen viewer is not opened behind it"
        );

        app.promote_startup_command_log_to_fullscreen();
        assert!(matches!(
            app.fullscreen_overlay,
            FullscreenOverlay::StartupLog
        ));
        let viewer = app.startup_log_viewer.as_ref().expect("promoted viewer");
        assert_eq!(viewer.display_name, "run.log");
        assert_eq!(viewer.content, "line one\nline two\n");
    }

    /// Same rule for the startup-log picker's filter, the other caret-bearing
    /// single-line field: a click on it must land the caret.
    #[test]
    fn the_startup_log_picker_filter_takes_a_click() {
        let mut app = test_app(default_bindings());
        app.prompt = PromptState::StartupCommandLogs(StartupCommandLogPrompt {
            return_to: None,
            scope_label: dux_core::prose::Prose::new().text("demo"),
            entries: Vec::new(),
            selected: 0,
            filter: TextInput::with_text("abcdef".to_string()),
            searching: true,
            content: String::new(),
            scroll_offset: 0,
            wrap_width: 0,
            wrapped: Vec::new(),
            focus: StartupCommandLogFocus::List,
        });
        render_once(&mut app);

        let OverlayMouseLayout::StartupCommandLogs { input, .. } = app.overlay_layout.active else {
            panic!("expected the startup-log picker layout");
        };
        let input = input.expect("the filter must publish its rect");

        app.handle_mouse(MouseEvent {
            kind: MouseEventKind::Down(MouseButton::Left),
            column: input.x + 2,
            row: input.y,
            modifiers: KeyModifiers::NONE,
        });

        let PromptState::StartupCommandLogs(prompt) = &app.prompt else {
            panic!("the picker must stay open");
        };
        assert_eq!(prompt.filter.cursor, 2, "the click must land the caret");
    }

    /// The whole journey, end to end, driven the way a user drives it: open the
    /// logs, see the newest run rendered, CLICK the older row (at coordinates
    /// taken from the rect the renderer published, never from string offsets),
    /// watch the preview swap, then promote to fullscreen.
    #[test]
    fn the_startup_log_journey_renders_and_takes_a_click_on_an_older_run() {
        let mut app = test_app(default_bindings());
        let (older, newer) = seed_two_startup_runs(&app);

        app.open_startup_command_logs().expect("open logs");
        drain_until(&mut app, "startup command logs picker to open", |app| {
            matches!(app.prompt, PromptState::StartupCommandLogs(_))
        });
        render_once(&mut app);

        // What the user actually sees on open: both runs listed, newest first,
        // with the newest run's output in the preview pane.
        let rendered = rendered_text(&mut app);
        assert!(
            rendered.contains(&newer) && rendered.contains(&older),
            "both runs must be listed: {rendered}"
        );
        assert!(
            rendered.contains("new log"),
            "the newest run's output must already be showing: {rendered}"
        );

        let OverlayMouseLayout::StartupCommandLogs { list, .. } = app.overlay_layout.active else {
            panic!("expected the startup-log picker layout");
        };
        // Each run occupies two rows (name + timestamp), so the second run's
        // first row is two below the first's.
        app.handle_mouse(MouseEvent {
            kind: MouseEventKind::Down(MouseButton::Left),
            column: list.x + 1,
            row: list.y + 2,
            modifiers: KeyModifiers::NONE,
        });
        assert_eq!(
            startup_logs_prompt(&app).selected,
            1,
            "the click must select the older run"
        );
        drain_until(&mut app, "older startup log preview", |app| {
            startup_logs_prompt(app).content == "old log"
        });

        render_once(&mut app);
        let rendered = rendered_text(&mut app);
        assert!(
            rendered.contains("old log"),
            "the preview must swap to the clicked run: {rendered}"
        );

        tap(&mut app, KeyCode::Enter);
        let viewer = app.startup_log_viewer.as_ref().expect("promoted viewer");
        assert_eq!(viewer.display_name, older);
        assert_eq!(viewer.content, "old log");
    }

    /// The picker's Close button is reachable from the keyboard: the focus key
    /// lands on it and the confirm key closes the picker rather than promoting
    /// the highlighted run to the viewer.
    #[test]
    fn the_startup_log_picker_close_button_is_reachable_by_keyboard() {
        let mut app = test_app(default_bindings());
        app.prompt = PromptState::StartupCommandLogs(startup_command_logs_prompt());
        install_startup_command_logs_overlay(&mut app, 2);

        tap(&mut app, KeyCode::Tab);
        tap(&mut app, KeyCode::Enter);

        assert!(
            matches!(app.prompt, PromptState::None),
            "the picker must be closed"
        );
        assert!(
            app.startup_log_viewer.is_none(),
            "confirming the focused Close button must CLOSE, not promote the run"
        );
    }

    /// Space acts on whatever has focus. With focus on Close that is the
    /// button; the output pane's Space-scrolls behaviour must not eat it.
    #[test]
    fn the_startup_log_picker_close_button_answers_to_space() {
        let mut app = test_app(default_bindings());
        app.prompt = PromptState::StartupCommandLogs(startup_command_logs_prompt());
        install_startup_command_logs_overlay(&mut app, 2);

        tap(&mut app, KeyCode::Tab);
        tap(&mut app, KeyCode::Char(' '));

        assert!(
            matches!(app.prompt, PromptState::None),
            "Space must activate the focused Close button"
        );
        assert!(app.startup_log_viewer.is_none());
    }

    /// Focus you cannot see is not focus: moving focus onto Close must change
    /// what the Close button LOOKS like. Coordinates come from the rect the
    /// renderer published, never from a string offset.
    #[test]
    fn the_startup_log_pickers_focused_close_button_renders_as_focused() {
        fn close_button_cells(app: &mut App) -> Vec<ratatui::buffer::Cell> {
            use ratatui::Terminal;
            use ratatui::backend::TestBackend;
            let mut terminal = Terminal::new(TestBackend::new(120, 40)).expect("terminal");
            terminal
                .draw(|frame| app.render(frame))
                .expect("render frame");
            let buf = terminal.backend().buffer().clone();
            let OverlayMouseLayout::StartupCommandLogs { close_button, .. } =
                app.overlay_layout.active
            else {
                panic!("expected the startup-log picker layout");
            };
            (close_button.y..close_button.y + close_button.height)
                .flat_map(|y| {
                    (close_button.x..close_button.x + close_button.width)
                        .map(move |x| (x, y))
                        .collect::<Vec<_>>()
                })
                .map(|(x, y)| buf[(x, y)].clone())
                .collect()
        }

        let mut app = test_app(default_bindings());
        app.prompt = PromptState::StartupCommandLogs(startup_command_logs_prompt());
        let unfocused = close_button_cells(&mut app);

        tap(&mut app, KeyCode::Tab);
        let focused = close_button_cells(&mut app);

        assert_ne!(
            unfocused, focused,
            "the Close button must render differently once it holds focus"
        );
    }

    /// A click moves focus to the region it hits BEFORE acting on it, so a
    /// click on a run leaves the confirm key promoting that run rather than
    /// firing the Close button focus happened to be sitting on.
    #[test]
    fn a_click_on_a_startup_log_run_takes_focus_back_from_the_close_button() {
        let mut app = test_app(default_bindings());
        app.prompt = PromptState::StartupCommandLogs(startup_command_logs_prompt());
        render_once(&mut app);

        tap(&mut app, KeyCode::Tab);
        let OverlayMouseLayout::StartupCommandLogs { list, .. } = app.overlay_layout.active else {
            panic!("expected the startup-log picker layout");
        };
        app.handle_mouse(MouseEvent {
            kind: MouseEventKind::Down(MouseButton::Left),
            column: list.x + 1,
            row: list.y + 2,
            modifiers: KeyModifiers::NONE,
        });

        assert_eq!(
            startup_logs_prompt(&app).focus,
            StartupCommandLogFocus::List,
            "the clicked region must take focus"
        );
        tap(&mut app, KeyCode::Enter);
        assert!(
            app.startup_log_viewer.is_some(),
            "so the confirm key promotes the clicked run instead of closing"
        );
    }

    /// Leaving the promoted viewer returns to the picker it came from, with
    /// the selection, the filter and the picker's own scroll intact. Reopening
    /// the whole browser to read the next run is the friction this removes.
    #[test]
    fn closing_the_promoted_startup_log_viewer_returns_to_the_picker() {
        let mut app = test_app(default_bindings());
        let (older, _newer) = seed_two_startup_runs(&app);

        app.open_startup_command_logs().expect("open logs");
        drain_until(&mut app, "startup command logs picker to open", |app| {
            matches!(app.prompt, PromptState::StartupCommandLogs(_))
        });
        render_once(&mut app);

        // Narrow to the older run, then walk onto it.
        begin_search(&mut app);
        type_text(&mut app, "old");
        assert_eq!(
            startup_logs_prompt(&app).selected,
            1,
            "the query must highlight the older run"
        );
        drain_until(&mut app, "older startup log preview", |app| {
            startup_logs_prompt(app).content == "old log"
        });

        tap(&mut app, KeyCode::Enter);
        assert_eq!(
            app.startup_log_viewer
                .as_ref()
                .expect("promoted viewer")
                .display_name,
            older
        );

        tap(&mut app, KeyCode::Esc);

        assert!(
            matches!(app.fullscreen_overlay, FullscreenOverlay::None)
                && app.startup_log_viewer.is_none(),
            "the viewer must be gone"
        );
        let prompt = startup_logs_prompt(&app);
        assert_eq!(prompt.selected, 1, "back on the run that was promoted");
        assert_eq!(prompt.filter.text, "old", "with the query still narrowing");
        assert!(prompt.searching, "and the search row still up");
        assert_eq!(prompt.content, "old log", "showing that run's output");
    }

    /// The return path is a ticket the PROMOTION issues, not an assumption
    /// about who opened the viewer. A viewer with no ticket still closes
    /// outright, so no future caller inherits a picker it never opened.
    #[test]
    fn closing_a_startup_log_viewer_with_no_parent_picker_closes_outright() {
        let mut app = startup_log_viewer_app();
        assert!(matches!(app.prompt, PromptState::None));

        tap(&mut app, KeyCode::Esc);

        assert!(matches!(app.fullscreen_overlay, FullscreenOverlay::None));
        assert!(app.startup_log_viewer.is_none());
        assert!(
            matches!(app.prompt, PromptState::None),
            "no picker may be conjured for a viewer that was not promoted from one"
        );
    }

    fn install_configure_startup_command_overlay(app: &mut App) {
        app.overlay_layout.active = OverlayMouseLayout::ConfigureStartupCommand {
            input: Rect::new(10, 6, 40, 4),
            cancel_button: Rect::new(10, 12, 16, 3),
            save_button: Rect::new(32, 12, 16, 3),
        };
    }

    fn install_startup_command_logs_overlay(app: &mut App, items: usize) {
        app.overlay_layout.active = OverlayMouseLayout::StartupCommandLogs {
            input: None,
            list: Rect::new(12, 5, 30, 12),
            body: Rect::new(44, 5, 40, 12),
            items,
            offset: 0,
            close_button: Rect::new(42, 18, 16, 3),
        };
    }

    /// Whether any cell of `area` in `buffer` wears the selection background.
    fn startup_log_highlighted(app: &App, buffer: &ratatui::buffer::Buffer, area: Rect) -> bool {
        (area.y..area.y + area.height).any(|y| {
            (area.x..area.x + area.width).any(|x| buffer[(x, y)].bg == app.theme.selection_bg)
        })
    }

    /// The selection a startup-log test stamps over the body's first three rows.
    fn startup_log_test_selection() -> TerminalSelection {
        TerminalSelection {
            anchor: TermGridPos { row: 0, col: 0 },
            end: TermGridPos { row: 2, col: 5 },
            dragging: false,
            origin: SelectionOrigin::default(),
            part: crate::app::CenterPart::Main,
        }
    }

    /// Render once and return everything on screen as text, one line per row.
    /// For assertions about what a user can SEE, as opposed to what a struct
    /// happens to hold.
    fn rendered_text(app: &mut App) -> String {
        use ratatui::Terminal;
        use ratatui::backend::TestBackend;
        let backend = TestBackend::new(120, 40);
        let mut terminal = Terminal::new(backend).expect("terminal");
        terminal
            .draw(|frame| app.render(frame))
            .expect("render frame");
        let buf = terminal.backend().buffer().clone();
        (0..buf.area.height)
            .map(|y| {
                (0..buf.area.width)
                    .map(|x| buf[(x, y)].symbol())
                    .collect::<String>()
            })
            .collect::<Vec<_>>()
            .join("\n")
    }

    fn startup_logs_state(app: &App) -> (bool, String, usize, usize) {
        let PromptState::StartupCommandLogs(prompt) = &app.prompt else {
            panic!("expected the startup-log picker, got {:?}", app.prompt);
        };
        (
            prompt.searching,
            prompt.filter.text.clone(),
            prompt.selected,
            App::startup_command_log_filtered_indices(prompt).len(),
        )
    }

    fn viewer_state(app: &App) -> (bool, String, u32) {
        let viewer = app
            .startup_log_viewer
            .as_ref()
            .expect("the log viewer must still be open");
        (
            viewer.searching,
            viewer.search.text.clone(),
            viewer.scroll_offset,
        )
    }

    fn startup_log_viewer_app() -> App {
        let mut app = test_app(default_bindings());
        app.startup_log_viewer = Some(StartupLogViewer {
            scope_label: dux_core::prose::Prose::new().text("demo"),
            path: Some(PathBuf::from("/tmp/startup-command.log")),
            display_name: "startup-command.log".to_string(),
            content: (0..200)
                .map(|line| format!("startup command output line {line}"))
                .collect::<Vec<_>>()
                .join("\n"),
            scroll_offset: 0,
            wrap_width: 0,
            wrapped: Vec::new(),
            search: TextInput::new(),
            searching: false,
            return_to: None,
        });
        app.fullscreen_overlay = FullscreenOverlay::StartupLog;
        app.mouse_layout.focused_term = Some(Rect::new(0, 0, 80, 20));
        app
    }
    /// Choosing an older run swaps the preview. The read is off-thread, so the
    /// selection moves immediately and the content follows.
    #[test]
    fn moving_the_picker_selection_previews_the_older_run() {
        let mut app = test_app(default_bindings());
        seed_two_startup_runs(&app);
        app.open_startup_command_logs().expect("open logs");
        drain_until(&mut app, "startup command logs picker to open", |app| {
            matches!(app.prompt, PromptState::StartupCommandLogs(_))
        });

        tap(&mut app, KeyCode::Down);
        assert_eq!(
            startup_logs_prompt(&app).selected,
            1,
            "the selection moves without waiting on the disk"
        );
        drain_until(&mut app, "older startup log preview", |app| {
            startup_logs_prompt(app).content == "old log"
        });
        assert_eq!(startup_logs_prompt(&app).content, "old log");
    }

    /// Paging down the fullscreen startup log a page at a time reaches the last
    /// line of a log longer than 65,535 wrapped rows.
    #[test]
    fn paging_the_fullscreen_log_past_the_u16_rows_reaches_its_last_line() {
        let mut app = test_app(default_bindings());
        app.startup_log_viewer = Some(crate::app::StartupLogViewer {
            scope_label: dux_core::prose::Prose::new()
                .text("project ")
                .quoted("demo"),
            path: None,
            display_name: "startup.log".to_string(),
            content: long_startup_log("log line"),
            scroll_offset: 0,
            wrap_width: 0,
            wrapped: Vec::new(),
            search: TextInput::new(),
            searching: false,
            return_to: None,
        });
        app.fullscreen_overlay = FullscreenOverlay::StartupLog;
        render_at(&mut app, 120, 40);

        // Paging until the view stops moving: the loop ends on its own either way.
        for _ in 0..=PAST_THE_U16_ROWS.0 {
            let before = app
                .startup_log_viewer
                .as_ref()
                .expect("viewer")
                .scroll_offset;
            app.handle_key(KeyEvent::new(KeyCode::PageDown, KeyModifiers::NONE))
                .expect("the page key");
            if app
                .startup_log_viewer
                .as_ref()
                .expect("viewer")
                .scroll_offset
                == before
            {
                break;
            }
        }

        let drawn = render_at(&mut app, 120, 40);
        let shown = (0..drawn.area.height)
            .map(|y| {
                (0..drawn.area.width)
                    .map(|x| drawn[(x, y)].symbol())
                    .collect::<String>()
            })
            .collect::<Vec<_>>()
            .join("\n");
        assert!(
            shown.contains(&format!("log line {}", PAST_THE_U16_ROWS.0 - 1)),
            "paging must reach the log's last line: {shown}"
        );
    }
}
