//! The folder browser: path editor, completion, add-project outcome, browse
//! list and error dialog.

use super::keys::is_reverse_tab;
use super::modal::binding_lookup_is_suppressed;
use super::mouse_events::wheel_lines;
use super::mouse_targets::{contains_point, cursor_from_single_line_click};
use super::standalone_chooser::PickerHalf;
use super::text_input::TextInput;
use super::{
    App, BrowsePurpose, CompletionAnswer, ConfirmFocus, MouseClickTarget, OverlayMouseLayout,
    PromptState, exit_search_clearing_filter,
};
use crate::keybindings::{Action, BindingScope};
use crate::numeric::u32_to_u16_wrapping;
use crossterm::event::{KeyCode, KeyEvent, KeyModifiers, MouseEvent, MouseEventKind};
use dux_core::project_browser::AddPathProbe;
use dux_core::pty::ScrollDirection;
use dux_core::worker::BrowserEntry;
use ratatui::layout::Rect;
use std::path::PathBuf;

/// What a completion key in the folder browser's path editor did.
enum CompletionKey {
    /// Moved the highlight among the candidates.
    Moved,
    /// Applied a candidate to the path.
    Applied,
    /// There were no candidates yet, so they must be looked up, and what to
    /// do once they land.
    NeedsCandidates(CompletionAnswer),
}

impl App {
    fn reset_project_browser_path_editor(&mut self) {
        if let PromptState::BrowseProjects {
            editing_path,
            path_input,
            tab_completions,
            tab_index,
            ..
        } = &mut self.prompt
        {
            *editing_path = false;
            path_input.clear();
            tab_completions.clear();
            *tab_index = 0;
        }
        // A lookup still out was for the editor just closed, and so was a
        // folder check: leaving the editor abandons what it asked for.
        self.path_completion.ask = None;
        self.browser_add.checking = None;
    }

    /// What a completion key did. With no candidates yet it asks for them,
    /// and a forward Tab wants the first one applied when they land.
    fn handle_project_browser_completion_key(
        key: KeyEvent,
        path_input: &mut TextInput,
        tab_completions: &[String],
        tab_index: &mut usize,
    ) -> CompletionKey {
        if tab_completions.is_empty() {
            return CompletionKey::NeedsCandidates(
                if key.code == KeyCode::Tab && !is_reverse_tab(key) {
                    CompletionAnswer::ApplyFirst
                } else {
                    CompletionAnswer::List
                },
            );
        }
        if key.code == KeyCode::Up || is_reverse_tab(key) {
            if *tab_index == 0 {
                *tab_index = tab_completions.len().saturating_sub(1);
            } else {
                *tab_index -= 1;
            }
        } else if key.code == KeyCode::Down {
            *tab_index = (*tab_index + 1) % tab_completions.len();
        }
        if key.code == KeyCode::Tab
            && !is_reverse_tab(key)
            && let Some(completion) = tab_completions.get(*tab_index)
        {
            path_input.set_text(completion.clone());
            CompletionKey::Applied
        } else {
            CompletionKey::Moved
        }
    }

    fn handle_project_browser_path_editor_key(&mut self, key: KeyEvent) {
        let is_plain_char =
            matches!(key.code, KeyCode::Char(_)) && !key.modifiers.contains(KeyModifiers::CONTROL);
        let action = if is_plain_char {
            None
        } else {
            self.bindings.lookup(&key, BindingScope::Browser)
        };
        if matches!(action, Some(Action::ExitPathEditorOnProjectAdd)) || key.code == KeyCode::Esc {
            self.reset_project_browser_path_editor();
            return;
        }

        let mut add_path = None;
        let mut refresh_completions = false;
        let mut ask_first = None;
        if let PromptState::BrowseProjects {
            path_input,
            tab_completions,
            tab_index,
            ..
        } = &mut self.prompt
        {
            match key.code {
                KeyCode::Tab | KeyCode::BackTab | KeyCode::Up | KeyCode::Down => {
                    match Self::handle_project_browser_completion_key(
                        key,
                        path_input,
                        tab_completions,
                        tab_index,
                    ) {
                        CompletionKey::Moved => {}
                        CompletionKey::Applied => refresh_completions = true,
                        CompletionKey::NeedsCandidates(on_answer) => {
                            ask_first = Some(on_answer);
                        }
                    }
                }
                KeyCode::Enter => add_path = Some(path_input.text.trim().to_string()),
                _ => refresh_completions = path_input.handle_key(key),
            }
        }
        if refresh_completions {
            self.refresh_path_editor_completions();
        }
        if let Some(on_answer) = ask_first {
            self.ask_for_path_completions(on_answer);
        }
        if let Some(path) = add_path {
            self.commit_browser_path(path);
        }
    }

    fn close_project_browser_prompt(&mut self) {
        if let PromptState::BrowseProjects {
            searching,
            filter,
            selected,
            ..
        } = &mut self.prompt
        {
            if exit_search_clearing_filter(searching, filter) {
                *selected = 0;
            } else {
                self.prompt = PromptState::None;
            }
        }
    }

    fn move_project_browser_selection(&mut self, direction: ScrollDirection) {
        let PromptState::BrowseProjects {
            entries,
            selected,
            filter,
            ..
        } = &mut self.prompt
        else {
            return;
        };
        if direction == ScrollDirection::Up {
            *selected = selected.saturating_sub(1);
            return;
        }
        let filtered_len = if filter.is_empty() {
            entries.len()
        } else {
            let needle = filter.text.to_lowercase();
            entries
                .iter()
                .filter(|entry| entry.label.to_lowercase().contains(&needle))
                .count()
        };
        if *selected + 1 < filtered_len {
            *selected += 1;
        }
    }

    fn begin_project_browser_path_editor(&mut self) {
        if let PromptState::BrowseProjects {
            current_dir,
            editing_path,
            path_input,
            ..
        } = &mut self.prompt
        {
            *editing_path = true;
            let mut path = current_dir.to_string_lossy().to_string();
            if !path.ends_with('/') {
                path.push('/');
            }
            path_input.set_text(path);
        }
        self.refresh_path_editor_completions();
    }

    /// The one place the browse purpose is consulted when a folder is chosen: the
    /// current-directory key and the typed-path confirm both end here.
    fn commit_browser_path(&mut self, path: String) {
        let Some(purpose) = (match &self.prompt {
            PromptState::BrowseProjects { purpose, .. } => Some(*purpose),
            _ => None,
        }) else {
            return;
        };
        match purpose {
            BrowsePurpose::AddProject => self.add_project_from_browser_path(&path),
            BrowsePurpose::StandaloneAgent => self.open_standalone_agent_name_prompt(path),
        }
    }

    pub(super) fn add_project_browser_current_directory(&mut self) {
        let Some(path) = (match &self.prompt {
            PromptState::BrowseProjects { current_dir, .. } => {
                Some(current_dir.to_string_lossy().to_string())
            }
            _ => None,
        }) else {
            return;
        };
        self.commit_browser_path(path);
    }

    fn handle_project_browser_search_key(&mut self, key: KeyEvent) {
        if let PromptState::BrowseProjects {
            filter, selected, ..
        } = &mut self.prompt
            && filter.handle_key(key)
        {
            *selected = 0;
        }
    }

    /// Route a key for the standalone picker's two halves. The pane-focus keys and
    /// moving off the chooser's last row or the explorer's first move between them;
    /// a key either half binds stays that half's. True when it was used here.
    fn route_standalone_chooser_key(&mut self, key: KeyEvent) -> bool {
        let Some(chooser_focused) = self.standalone_chooser_focus() else {
            return false;
        };
        let explorer_searching = matches!(
            self.prompt,
            PromptState::BrowseProjects {
                searching: true,
                ..
            }
        );
        let in_field = if chooser_focused {
            matches!(
                &self.prompt,
                PromptState::BrowseProjects { project_chooser, .. }
                    if project_chooser.list.searching
            )
        } else {
            explorer_searching
        };
        let suppressed = binding_lookup_is_suppressed(
            key,
            if in_field {
                crate::app::modal::TextFieldFocus::Field
            } else {
                crate::app::modal::TextFieldFocus::Elsewhere
            },
            self.extended_keys,
        );
        let own = if chooser_focused {
            self.bindings
                .lookup(&key, BindingScope::ProjectChooser)
                .or_else(|| self.bindings.lookup(&key, BindingScope::Palette))
        } else {
            self.bindings.lookup(&key, BindingScope::Browser)
        };
        if !suppressed
            && own.is_none()
            && matches!(
                self.bindings.lookup(&key, BindingScope::Global),
                Some(Action::FocusNext | Action::FocusPrev)
            )
        {
            self.focus_standalone_picker(if chooser_focused {
                PickerHalf::Explorer
            } else {
                PickerHalf::Chooser
            });
            return true;
        }
        if chooser_focused {
            self.handle_standalone_chooser_key(key);
            return true;
        }
        let at_top = matches!(
            &self.prompt,
            PromptState::BrowseProjects { selected: 0, filter, .. } if filter.is_empty()
        );
        if at_top && !explorer_searching && !suppressed && own == Some(Action::MoveUp) {
            self.focus_standalone_picker(PickerHalf::Chooser);
            return true;
        }
        false
    }

    pub(super) fn handle_project_browser_prompt_key(&mut self, key: KeyEvent) -> Option<bool> {
        let PromptState::BrowseProjects {
            editing_path,
            searching,
            ..
        } = &self.prompt
        else {
            return None;
        };
        let is_editing_path = *editing_path;
        let is_searching = *searching;

        if is_editing_path {
            self.handle_project_browser_path_editor_key(key);
            return Some(false);
        }

        if self.route_standalone_chooser_key(key) {
            return Some(false);
        }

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
            self.bindings.lookup(&key, BindingScope::Browser)
        };

        match action {
            Some(Action::CloseOverlay) => {
                self.close_project_browser_prompt();
            }
            Some(Action::SearchToggle) if !is_searching => {
                if let PromptState::BrowseProjects {
                    filter, searching, ..
                } = &mut self.prompt
                {
                    filter.move_end();
                    *searching = true;
                }
            }
            Some(Action::MoveDown) => {
                self.move_project_browser_selection(ScrollDirection::Down);
            }
            Some(Action::MoveUp) => {
                self.move_project_browser_selection(ScrollDirection::Up);
            }
            Some(Action::GoToPath) if !is_searching => {
                self.begin_project_browser_path_editor();
            }
            // Search suppresses the keys that belong to its caret before this
            // confirm action is resolved.
            Some(Action::OpenEntry) => {
                self.open_selected_browser_entry();
            }
            Some(Action::AddCurrentDir) if !is_searching => {
                self.add_project_browser_current_directory();
            }
            _ => {
                if is_searching {
                    self.handle_project_browser_search_key(key);
                }
            }
        }

        Some(false)
    }

    pub(super) fn handle_add_project_failed_prompt_key(&mut self, key: KeyEvent) -> Option<bool> {
        if !matches!(self.prompt, PromptState::AddProjectFailed { .. }) {
            return None;
        }
        if self.scroll_error_dialog_for(&key) {
            return Some(false);
        }
        let action = self.bindings.lookup(&key, BindingScope::Dialog);
        if matches!(action, Some(Action::Confirm | Action::CloseOverlay))
            || key.code == KeyCode::Char(' ')
        {
            self.resolve_add_project_failed();
        }
        Some(false)
    }

    fn visible_browser_entries(&self) -> Vec<BrowserEntry> {
        if let PromptState::BrowseProjects {
            entries, filter, ..
        } = &self.prompt
        {
            if filter.is_empty() {
                entries.clone()
            } else {
                let needle = filter.text.to_lowercase();
                entries
                    .iter()
                    .filter(|entry| entry.label.to_lowercase().contains(&needle))
                    .cloned()
                    .collect()
            }
        } else {
            Vec::new()
        }
    }

    fn set_browser_selection(&mut self, index: usize) {
        let count = self.visible_browser_entries().len();
        if count == 0 {
            return;
        }
        if let PromptState::BrowseProjects { selected, .. } = &mut self.prompt {
            *selected = index.min(count.saturating_sub(1));
        }
    }

    pub(super) fn set_browser_input_cursor_from_mouse(&mut self, column: u16) {
        let OverlayMouseLayout::BrowseProjects {
            input: Some(input_area),
            ..
        } = self.overlay_layout.active
        else {
            return;
        };
        // A click into the explorer's field is where the keys go next.
        self.focus_standalone_picker(PickerHalf::Explorer);
        if let PromptState::BrowseProjects {
            filter,
            searching,
            editing_path,
            path_input,
            ..
        } = &mut self.prompt
        {
            if *editing_path {
                path_input.cursor = cursor_from_single_line_click(
                    &path_input.text,
                    path_input.cursor,
                    input_area,
                    4,
                    column,
                );
            } else {
                filter.cursor = cursor_from_single_line_click(
                    &filter.text,
                    filter.cursor,
                    input_area,
                    2,
                    column,
                );
                *searching = true;
            }
        }
    }

    fn open_selected_browser_entry(&mut self) {
        let visible = self.visible_browser_entries();
        let mut browse_to: Option<PathBuf> = None;
        if let PromptState::BrowseProjects {
            current_dir,
            entries,
            loading,
            selected,
            filter,
            ..
        } = &mut self.prompt
            && let Some(entry) = visible.get(*selected)
        {
            let new_dir = entry.path.clone();
            current_dir.clone_from(&new_dir);
            entries.clear();
            *loading = true;
            *selected = 0;
            filter.clear();
            browse_to = Some(new_dir);
        }
        if let Some(dir) = browse_to {
            self.engine.spawn_browser_entries(&dir);
        }
    }

    /// The wheel over a project chooser's rows or the folder explorer's moves
    /// that list's cursor; `None` when the notch is over neither list.
    pub(super) fn handle_project_lists_wheel(&mut self, mouse: MouseEvent) -> Option<bool> {
        let direction = match mouse.kind {
            MouseEventKind::ScrollDown => ScrollDirection::Down,
            MouseEventKind::ScrollUp => ScrollDirection::Up,
            _ => return None,
        };
        let over = |list: Rect| contains_point(list, mouse.column, mouse.row);
        let notch = wheel_lines::<usize>();
        match (self.overlay_layout.active, &mut self.prompt) {
            (
                OverlayMouseLayout::PickProject {
                    list: rows, items, ..
                },
                PromptState::PickProject { list, .. },
            ) if over(rows) => {
                for _ in 0..notch {
                    match direction {
                        ScrollDirection::Down => list.move_down(items),
                        ScrollDirection::Up => list.move_up(),
                    }
                }
            }
            (
                OverlayMouseLayout::BrowseProjects {
                    list: explorer_rows,
                    chooser,
                    ..
                },
                PromptState::BrowseProjects {
                    project_chooser,
                    editing_path,
                    ..
                },
            ) => {
                if chooser.is_some_and(|chooser| over(chooser.list)) {
                    project_chooser.focused = true;
                    project_chooser.scroll_cursor(direction, notch);
                } else if over(explorer_rows) {
                    if !*editing_path {
                        project_chooser.focused = false;
                        self.scroll_browser_selection(direction, notch);
                    }
                } else {
                    return None;
                }
            }
            _ => return None,
        }
        Some(false)
    }

    /// Move the explorer's cursor `rows` rows, never past either end of the
    /// entries the filter leaves.
    fn scroll_browser_selection(&mut self, direction: ScrollDirection, rows: usize) {
        let last = self.visible_browser_entries().len().saturating_sub(1);
        if let PromptState::BrowseProjects { selected, .. } = &mut self.prompt {
            *selected = match direction {
                ScrollDirection::Down => (*selected + rows).min(last),
                ScrollDirection::Up => selected.saturating_sub(rows).min(last),
            };
        }
    }

    #[expect(
        clippy::disallowed_methods,
        reason = "browsing the folder the person types, which runs on a worker"
    )]
    fn path_editor_completion_candidates(input: &str) -> Vec<String> {
        let input_path = PathBuf::from(input);
        let (search_dir, prefix) = if input_path.is_dir() && input.ends_with('/') {
            (input_path, String::new())
        } else {
            let parent = input_path
                .parent()
                .unwrap_or_else(|| std::path::Path::new("/"));
            let file_name = input_path
                .file_name()
                .map_or_default(|f| f.to_string_lossy().to_string());
            (parent.to_path_buf(), file_name)
        };

        let Ok(read) = std::fs::read_dir(search_dir.clone()) else {
            return Vec::new();
        };
        let prefix_lower = prefix.to_lowercase();
        let mut candidates: Vec<String> = read
            .filter_map(std::result::Result::ok)
            .filter(|entry| entry.path().is_dir())
            .filter(|entry| {
                let name = entry.file_name().to_string_lossy().to_lowercase();
                !name.starts_with('.') && name.starts_with(&prefix_lower)
            })
            .map(|entry| {
                let mut full = search_dir
                    .join(entry.file_name())
                    .to_string_lossy()
                    .to_string();
                full.push('/');
                full
            })
            .collect();
        candidates.sort();
        candidates
    }

    /// The typed path changed: the candidates shown are for the old one, so
    /// they go, and the new ones are looked up.
    pub(super) fn refresh_path_editor_completions(&mut self) {
        if let PromptState::BrowseProjects {
            editing_path: true,
            tab_completions,
            tab_index,
            ..
        } = &mut self.prompt
        {
            tab_completions.clear();
            *tab_index = 0;
        }
        self.ask_for_path_completions(CompletionAnswer::List);
    }

    /// Look up the completions for the typed path on a worker, since this runs
    /// on every keystroke; an ask already out for the same path takes on a Tab.
    fn ask_for_path_completions(&mut self, on_answer: CompletionAnswer) {
        let input = match &self.prompt {
            PromptState::BrowseProjects {
                editing_path: true,
                path_input,
                ..
            } => path_input.text.clone(),
            _ => return,
        };
        if let Some(ask) = &mut self.path_completion.ask
            && ask.input == input
        {
            if on_answer == CompletionAnswer::ApplyFirst {
                ask.on_answer = CompletionAnswer::ApplyFirst;
            }
            return;
        }
        let id = self.path_completion.next;
        self.path_completion.next += 1;
        self.path_completion.ask = Some(crate::app::PathCompletionAsk {
            id,
            input: input.clone(),
            on_answer,
        });
        self.spawn_quiet_ui_job(
            move || Self::path_editor_completion_candidates(&input),
            move |app: &mut App, candidates: Option<Vec<String>>| match candidates {
                Some(candidates) => app.land_path_completions(id, candidates),
                // A lookup that stopped answers nothing; the next ask must not
                // wait on it.
                None => {
                    app.path_completion.ask.take_if(|ask| ask.id == id);
                }
            },
        );
    }

    /// Show the candidates a lookup found, if they are still for the newest
    /// ask and the path it was asked about.
    fn land_path_completions(&mut self, id: u64, candidates: Vec<String>) {
        let Some(ask) = self.path_completion.ask.take_if(|ask| ask.id == id) else {
            return;
        };
        let PromptState::BrowseProjects {
            editing_path: true,
            path_input,
            tab_completions,
            tab_index,
            ..
        } = &mut self.prompt
        else {
            return;
        };
        if path_input.text != ask.input {
            return;
        }
        *tab_completions = candidates;
        *tab_index = 0;
        if ask.on_answer == CompletionAnswer::ApplyFirst
            && let Some(first) = tab_completions.first().cloned()
        {
            path_input.set_text(first);
            self.refresh_path_editor_completions();
        }
    }

    /// Add the folder the browser chose; what it is comes from a worker, and
    /// the browser stays open until the answer lands.
    pub(super) fn add_project_from_browser_path(&mut self, path: &str) {
        let shown = path.trim().to_string();
        // One check at a time per browser: a second confirm while one is out
        // would race it to the add.
        if self.browser_add.checking.is_some() {
            self.set_info(dux_core::status_text![
                "dux is still checking a folder for this browser; ",
                q(&shown),
                " was not checked. Confirm it again once the check ends."
            ]);
            return;
        }
        let instance = self.browser_add.instance;
        let id = self.browser_add.next;
        self.browser_add.next += 1;
        self.browser_add.checking = Some(id);
        self.spawn_add_path_probe(path, move |app: &mut App, probe| {
            // The answer belongs to the browser that asked and is still open;
            // one the user has closed or replaced since gets nothing.
            let asked = app.browser_add.checking == Some(id);
            if asked {
                app.browser_add.checking = None;
            }
            let Some(probe) = probe else { return };
            let still_open = matches!(
                app.prompt,
                PromptState::BrowseProjects {
                    purpose: BrowsePurpose::AddProject,
                    ..
                }
            );
            if !asked || app.browser_add.instance != instance || !still_open {
                return;
            }
            let return_prompt = app.prompt.clone();
            app.continue_browser_add(probe, return_prompt);
        });
    }

    fn continue_browser_add(&mut self, probe: AddPathProbe, return_prompt: PromptState) {
        match probe {
            // A plain folder gets the adopt-a-folder prompt; anything else
            // keeps the failure modal with the original add error.
            AddPathProbe::Initable {
                path,
                gitignore_candidates,
                ..
            } => {
                self.prompt = PromptState::ConfirmInitRepo {
                    path: path.to_string_lossy().to_string(),
                    name: String::new(),
                    candidates: gitignore_candidates,
                    focus: ConfirmFocus::Cancel,
                    return_prompt: Box::new(return_prompt),
                };
            }
            AddPathProbe::Refused(message) => {
                self.open_add_project_failed_modal(message, return_prompt);
            }
            AddPathProbe::Repository(repository) => {
                self.prompt = PromptState::None;
                if let Err(error) = self.add_probed_project(repository, String::new()) {
                    self.open_add_project_failed_modal(format!("{error:#}").into(), return_prompt);
                }
            }
        }
    }

    fn open_add_project_failed_modal(
        &mut self,
        message: dux_core::status_text::StatusText,
        return_prompt: PromptState,
    ) {
        self.prompt = PromptState::AddProjectFailed {
            message,
            return_prompt: Box::new(return_prompt),
            scroll: 0,
        };
    }

    /// Apply `key` to the open error dialog's message scroll, reporting whether
    /// it was a scroll key; the vocabulary is the Help scope's.
    pub(crate) fn scroll_error_dialog_for(&mut self, key: &KeyEvent) -> bool {
        // The dialog's own keys win: a key bound to one of its actions keeps
        // that meaning, and the conflict check reports one bound both ways.
        if self.bindings.lookup(key, BindingScope::Dialog).is_some() {
            return false;
        }
        let Some(action) = self.bindings.lookup(key, BindingScope::Help) else {
            return false;
        };
        let page = i32::from(self.last_error_dialog_height.max(1));
        match action {
            Action::MoveDown => self.scroll_error_dialog(1),
            Action::MoveUp => self.scroll_error_dialog(-1),
            Action::ScrollPageDown => self.scroll_error_dialog(page),
            Action::ScrollPageUp => self.scroll_error_dialog(-page),
            Action::ScrollToBottom => self.scroll_error_dialog(i32::from(u16::MAX)),
            Action::ScrollToTop => self.scroll_error_dialog(-i32::from(u16::MAX)),
            _ => return false,
        }
        true
    }

    /// Scroll the open error dialog's message by `delta` rows, clamped to the
    /// extent the renderer last recorded.
    pub(crate) fn scroll_error_dialog(&mut self, delta: i32) {
        let max = self
            .last_error_dialog_lines
            .saturating_sub(self.last_error_dialog_height.max(1));
        let (PromptState::ConfigReloadFailed { scroll, .. }
        | PromptState::AddProjectFailed { scroll, .. }) = &mut self.prompt
        else {
            return;
        };
        let next = if delta >= 0 {
            scroll.saturating_add(u32_to_u16_wrapping(delta.unsigned_abs()))
        } else {
            scroll.saturating_sub(u32_to_u16_wrapping(delta.unsigned_abs()))
        };
        *scroll = next.min(max);
    }

    pub(super) fn resolve_add_project_failed(&mut self) -> bool {
        let return_prompt = match std::mem::replace(&mut self.prompt, PromptState::None) {
            PromptState::AddProjectFailed { return_prompt, .. } => *return_prompt,
            other => {
                self.prompt = other;
                return false;
            }
        };
        self.prompt = return_prompt;
        false
    }

    pub(super) fn click_browse_project_item(&mut self, index: usize) {
        let double_click = self.register_mouse_click(MouseClickTarget::CommandPalette, Some(index));
        // A click into the explorer is where the keys go next.
        self.focus_standalone_picker(PickerHalf::Explorer);
        self.set_browser_selection(index);
        if double_click {
            self.open_selected_browser_entry();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::app::test_support::*;
    use crate::app::{ConfigReloadFailedFocus, ConfirmAnswer, LeftItem};
    use crate::model::ProjectBranchStatus;
    use crossterm::event::{KeyModifiers, MouseButton};
    use dux_core::engine::InFlightKey;
    use dux_core::worker::{PullTarget, WorkerEvent};
    use tempfile::tempdir;

    /// A long, multi-line error must be reachable with the keyboard, and the
    /// scroll keys must not fire the dialog's buttons on the way. Both error
    /// dialogs share the handler, so both are checked.
    #[test]
    fn the_error_dialogs_scroll_their_message_without_dismissing_themselves() {
        let long = (0..40)
            .map(|i| format!("error detail line {i}"))
            .collect::<Vec<_>>()
            .join("\n");
        for which in 0..2 {
            let mut app = test_app(default_bindings());
            app.prompt = if which == 0 {
                PromptState::ConfigReloadFailed {
                    error: long.clone(),
                    recover_old_config: false,
                    focus: ConfigReloadFailedFocus::Close,
                    scroll: 0,
                }
            } else {
                PromptState::AddProjectFailed {
                    message: long.clone().into(),
                    return_prompt: Box::new(PromptState::None),
                    scroll: 0,
                }
            };
            // What the renderer would have recorded for a 40-line message in a
            // 12-row pane.
            app.last_error_dialog_lines = 44;
            app.last_error_dialog_height = 12;

            let scroll_of = |app: &App| match &app.prompt {
                PromptState::ConfigReloadFailed { scroll, .. }
                | PromptState::AddProjectFailed { scroll, .. } => *scroll,
                other => panic!("the dialog dismissed itself: {other:?}"),
            };

            app.handle_key(KeyEvent::new(KeyCode::Down, KeyModifiers::NONE))
                .expect("scroll down one line");
            assert_eq!(scroll_of(&app), 1);
            app.handle_key(KeyEvent::new(KeyCode::PageDown, KeyModifiers::NONE))
                .expect("scroll down a page");
            assert_eq!(scroll_of(&app), 13);
            app.handle_key(KeyEvent::new(KeyCode::End, KeyModifiers::NONE))
                .expect("scroll to the bottom");
            assert_eq!(
                scroll_of(&app),
                32,
                "End must reach the last row of the message, not overshoot it"
            );
            app.handle_key(KeyEvent::new(KeyCode::Home, KeyModifiers::NONE))
                .expect("scroll back to the top");
            assert_eq!(scroll_of(&app), 0);

            // The checkbox (config reload) and the buttons still work: a scroll
            // key must not have consumed Space or Enter.
            if which == 0 {
                app.handle_key(KeyEvent::new(KeyCode::Tab, KeyModifiers::NONE))
                    .expect("move focus");
                assert!(matches!(app.prompt, PromptState::ConfigReloadFailed { .. }));
            }
            app.handle_key(KeyEvent::new(KeyCode::Esc, KeyModifiers::NONE))
                .expect("dismiss");
            assert!(
                matches!(app.prompt, PromptState::None),
                "Esc must still dismiss the dialog"
            );
        }
    }

    #[test]
    fn project_pull_completion_clears_in_flight_guard() {
        let mut app = test_app(default_bindings());
        let repo_path = app.engine.projects[0].path.clone();
        app.engine.mark_in_flight(InFlightKey::ProjectFolder {
            path: repo_path.clone(),
            action: dux_core::engine::ProjectFolderAction::Pull,
        });

        app.engine
            .worker_tx
            .send(WorkerEvent::PullCompleted {
                repo_path: repo_path.clone(),
                target: PullTarget::Project {
                    project_id: app.engine.projects[0].id.clone(),
                    project_name: app.engine.projects[0].name.clone(),
                    leading_branch: app.engine.projects[0].leading_branch.clone(),
                },
                result: Ok(dux_core::worker::PullOutcome::Pulled {
                    current_branch: Some("feature/demo".to_string()),
                    default_warning: None,
                }),
                status: dux_core::engine::ResolvedFinal::new(
                    format!("pull-project:{}", app.engine.projects[0].id),
                    dux_core::engine::Final::info(format!(
                        "Refreshed project \"{}\". Local branch is up to date with remote.",
                        app.engine.projects[0].name
                    )),
                ),
            })
            .expect("queue worker event");

        app.drain_events();

        assert_eq!(app.engine.project_folder_action(&repo_path), None);
        assert_eq!(app.engine.projects[0].current_branch, "feature/demo");
        assert_eq!(
            app.engine.projects[0].branch_status,
            ProjectBranchStatus::NotLeading
        );
        assert_eq!(app.status.tone(), crate::statusline::StatusTone::Info);
    }

    /// `manage-projects` remembers nothing: after a project's actions were
    /// open, the next project command still acts on the selected agent's own
    /// project, whatever was picked from the list before.
    #[test]
    fn manage_projects_leaves_no_hidden_target_behind() {
        let mut app = test_app(default_bindings());
        let other = add_agentless_project(&mut app, "project-2", "empty");
        let own = app.engine.sessions[0]
            .project_id()
            .expect("the seeded agent has a project")
            .to_string();
        app.selected_left = app
            .left_items()
            .iter()
            .position(|item| matches!(item, LeftItem::Session(_)))
            .expect("a session row");

        app.execute_command("manage-projects").unwrap();
        let row_of_other = match &app.prompt {
            PromptState::PickProject { entries, .. } => entries
                .iter()
                .position(|entry| entry.id == other)
                .expect("listed"),
            other => panic!("expected the project list, got {other:?}"),
        };
        for _ in 0..row_of_other {
            app.handle_key(KeyEvent::new(KeyCode::Down, KeyModifiers::NONE))
                .unwrap();
        }
        app.handle_key(KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE))
            .unwrap();
        app.handle_key(KeyEvent::new(KeyCode::Esc, KeyModifiers::NONE))
            .unwrap();
        app.handle_key(KeyEvent::new(KeyCode::Esc, KeyModifiers::NONE))
            .unwrap();
        assert!(matches!(app.prompt, PromptState::None));

        assert_eq!(
            app.selected_project().map(|p| p.id.clone()),
            Some(own.clone())
        );
        app.execute_command("configure-project-env").unwrap();
        match &app.prompt {
            PromptState::ConfigureProjectEnv { project_id, .. } => assert_eq!(project_id, &own),
            other => panic!("expected the environment editor, got {other:?}"),
        }
    }

    #[test]
    fn mouse_click_project_browser_row_selects_then_double_click_opens_entry() {
        let mut app = test_app(default_bindings());
        let root = PathBuf::from(&app.engine.projects[0].path);
        let child = root.join("child");
        std::fs::create_dir_all(&child).expect("child dir");
        app.prompt = PromptState::BrowseProjects {
            purpose: crate::app::BrowsePurpose::AddProject,
            current_dir: root.clone(),
            entries: vec![crate::app::BrowserEntry {
                path: child.clone(),
                label: "child/".to_string(),
                is_git_repo: false,
                is_parent: false,
            }],
            loading: false,
            selected: 0,
            filter: TextInput::new(),
            searching: false,
            editing_path: false,
            path_input: TextInput::new(),
            tab_completions: Vec::new(),
            tab_index: 0,
            project_chooser: crate::app::StandaloneProjectChooser::default(),
        };
        install_browser_overlay(&mut app, 1);

        app.handle_mouse(mouse(MouseEventKind::Down(MouseButton::Left), 15, 6));
        assert!(matches!(
            app.prompt,
            PromptState::BrowseProjects { selected: 0, .. }
        ));

        app.handle_mouse(mouse(MouseEventKind::Down(MouseButton::Left), 15, 6));
        match &app.prompt {
            PromptState::BrowseProjects {
                current_dir,
                loading,
                selected,
                ..
            } => {
                assert_eq!(current_dir, &child);
                assert!(*loading);
                assert_eq!(*selected, 0);
            }
            _ => panic!("expected browse projects prompt"),
        }
    }

    #[test]
    fn mouse_click_browser_search_input_moves_cursor_and_edits_filter() {
        let mut app = test_app(default_bindings());
        app.prompt = PromptState::BrowseProjects {
            purpose: crate::app::BrowsePurpose::AddProject,
            current_dir: PathBuf::from(&app.engine.projects[0].path),
            entries: Vec::new(),
            loading: false,
            selected: 0,
            filter: TextInput::with_text("child".to_string()),
            searching: false,
            editing_path: false,
            path_input: TextInput::new(),
            tab_completions: Vec::new(),
            tab_index: 0,
            project_chooser: crate::app::StandaloneProjectChooser::default(),
        };
        install_browser_overlay(&mut app, 0);

        app.handle_mouse(mouse(MouseEventKind::Down(MouseButton::Left), 19, 4));
        app.handle_key(KeyEvent::new(KeyCode::Char('X'), KeyModifiers::NONE))
            .unwrap();

        match &app.prompt {
            PromptState::BrowseProjects {
                filter, searching, ..
            } => {
                assert_eq!(filter.text, "chXild");
                assert_eq!(filter.cursor, 3);
                assert!(*searching);
            }
            other => panic!("expected browse projects prompt, got {other:?}"),
        }
    }

    #[test]
    fn mouse_click_browser_path_input_moves_cursor_and_edits_path() {
        let mut app = test_app(default_bindings());
        app.prompt = PromptState::BrowseProjects {
            purpose: crate::app::BrowsePurpose::AddProject,
            current_dir: PathBuf::from(&app.engine.projects[0].path),
            entries: Vec::new(),
            loading: false,
            selected: 0,
            filter: TextInput::new(),
            searching: false,
            editing_path: true,
            path_input: TextInput::with_text("abcd".to_string()),
            tab_completions: Vec::new(),
            tab_index: 0,
            project_chooser: crate::app::StandaloneProjectChooser::default(),
        };
        install_browser_overlay(&mut app, 0);

        app.handle_mouse(mouse(MouseEventKind::Down(MouseButton::Left), 20, 4));
        app.handle_key(KeyEvent::new(KeyCode::Char('X'), KeyModifiers::NONE))
            .unwrap();

        match &app.prompt {
            PromptState::BrowseProjects { path_input, .. } => {
                assert_eq!(path_input.text, "aXbcd");
                assert_eq!(path_input.cursor, 2);
            }
            other => panic!("expected browse projects prompt, got {other:?}"),
        }
    }

    #[test]
    fn project_browser_typed_enter_failure_opens_modal_and_restores_path() {
        // A folder INSIDE an existing repository must open the failure modal
        // (with the root-naming message from the shared engine gate), never
        // the adopt-a-folder prompt; dismissing it restores the typed path.
        // (A plain non-repo folder now opens ConfirmInitRepo instead; see
        // project_browser_plain_folder_opens_init_repo_prompt.)
        let mut app = test_app(default_bindings());
        let root = PathBuf::from(&app.engine.projects[0].path);
        let outside = tempdir().expect("outside tempdir");
        let run = |args: &[&str]| {
            assert!(
                dux_core::test_git::fixture_git()
                    .args(args)
                    .current_dir(outside.path())
                    .output()
                    .expect("spawn git")
                    .status
                    .success()
            );
        };
        run(&["init", "-q", "-b", "main"]);
        let typed = outside.path().join("subdir");
        std::fs::create_dir_all(&typed).expect("typed dir");
        // The modal names the folder as the filesystem resolves it, which
        // differs from the typed spelling when the temporary folder sits behind
        // a symbolic link (macOS).
        let resolved = typed.canonicalize().expect("resolved typed dir");
        app.prompt = PromptState::BrowseProjects {
            purpose: crate::app::BrowsePurpose::AddProject,
            current_dir: root,
            entries: Vec::new(),
            loading: false,
            selected: 0,
            filter: TextInput::new(),
            searching: false,
            editing_path: true,
            path_input: TextInput::with_text(typed.to_string_lossy().to_string()),
            tab_completions: Vec::new(),
            tab_index: 0,
            project_chooser: crate::app::StandaloneProjectChooser::default(),
        };

        app.handle_key(KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE))
            .unwrap();
        crate::app::test_support::finish_ui_jobs(&mut app);

        match &app.prompt {
            PromptState::AddProjectFailed { message, .. } => {
                assert!(
                    message.contains("is inside the git repository at"),
                    "the modal must name the enclosing root, got: {message}"
                );
                let chips: Vec<&str> = message
                    .segments()
                    .expect("built from parts")
                    .iter()
                    .filter_map(|segment| match segment {
                        dux_core::prose::ProseSegment::Name { name, .. } => Some(name.as_str()),
                        dux_core::prose::ProseSegment::Text(_) => None,
                    })
                    .collect();
                assert!(
                    chips.contains(&resolved.to_string_lossy().as_ref()),
                    "the folder is a chip, got {chips:?}"
                );
            }
            other => panic!("expected add-project failure modal, got {other:?}"),
        }

        app.handle_key(KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE))
            .unwrap();

        match &app.prompt {
            PromptState::BrowseProjects {
                editing_path,
                path_input,
                ..
            } => {
                assert!(*editing_path);
                assert_eq!(path_input.text, typed.to_string_lossy());
            }
            other => panic!("expected browser prompt restored, got {other:?}"),
        }
    }

    /// Esc after confirming a folder abandons the check: when the answer
    /// lands, no dialog opens and nothing is added.
    #[test]
    fn escaping_a_browser_check_abandons_its_answer() {
        let mut app = test_app(default_bindings());
        let outside = tempdir().expect("outside tempdir");
        app.prompt = browser_typing(&app, outside.path());

        app.handle_key(KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE))
            .unwrap();
        app.handle_key(KeyEvent::new(KeyCode::Esc, KeyModifiers::NONE))
            .unwrap();
        crate::app::test_support::finish_ui_jobs(&mut app);

        assert!(
            matches!(
                app.prompt,
                PromptState::BrowseProjects {
                    editing_path: false,
                    ..
                }
            ),
            "the abandoned answer opened {:?}",
            app.prompt
        );
    }

    /// A completion asked for an editor since closed does not reach the one
    /// opened after it, even when the text is the same.
    #[test]
    fn a_closed_path_editors_completion_does_not_reach_the_next_one() {
        let mut app = test_app(default_bindings());
        let root = tempdir().expect("root");
        std::fs::create_dir_all(root.path().join("alpha")).expect("alpha");
        let typed = format!("{}/", root.path().display());
        let mut browser = browser_typing(&app, root.path());
        if let PromptState::BrowseProjects { path_input, .. } = &mut browser {
            path_input.set_text(typed.clone());
        }
        app.prompt = browser;

        // A Tab before the candidates land asks for the first to be applied.
        app.handle_key(KeyEvent::new(KeyCode::Tab, KeyModifiers::NONE))
            .unwrap();
        app.reset_project_browser_path_editor();
        if let PromptState::BrowseProjects {
            editing_path,
            path_input,
            ..
        } = &mut app.prompt
        {
            *editing_path = true;
            path_input.set_text(typed.clone());
        }
        app.refresh_path_editor_completions();
        crate::app::test_support::finish_ui_jobs(&mut app);

        let PromptState::BrowseProjects { path_input, .. } = &app.prompt else {
            panic!("expected the browser");
        };
        assert_eq!(path_input.text, typed, "the closed editor's Tab applied");
    }

    /// A lookup that cannot start leaves nothing behind for the next one to
    /// wait on.
    #[test]
    fn a_path_completion_that_cannot_start_is_let_go() {
        let mut app = test_app(default_bindings());
        let root = tempdir().expect("root");
        app.prompt = browser_typing(&app, root.path());

        crate::app::ui_jobs::fail_next_quiet_spawn();
        app.refresh_path_editor_completions();

        assert!(app.path_completion.ask.is_none());
    }

    #[test]
    fn project_browser_typed_enter_duplicate_failure_restores_path() {
        let mut app = test_app(default_bindings());
        let root = PathBuf::from(&app.engine.projects[0].path);
        app.prompt = PromptState::BrowseProjects {
            purpose: crate::app::BrowsePurpose::AddProject,
            current_dir: root.clone(),
            entries: Vec::new(),
            loading: false,
            selected: 0,
            filter: TextInput::new(),
            searching: false,
            editing_path: true,
            path_input: TextInput::with_text(root.to_string_lossy().to_string()),
            tab_completions: Vec::new(),
            tab_index: 0,
            project_chooser: crate::app::StandaloneProjectChooser::default(),
        };

        app.handle_key(KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE))
            .unwrap();
        crate::app::test_support::finish_ui_jobs(&mut app);

        match &app.prompt {
            PromptState::AddProjectFailed { message, .. } => {
                assert!(message.contains("already registered"));
            }
            other => panic!("expected add-project failure modal, got {other:?}"),
        }
    }

    #[test]
    fn added_project_appears_in_workspace_after_save_completes() {
        let mut app = test_app(default_bindings());
        let project_dir = app.engine.paths.root.join("second-project");
        std::fs::create_dir_all(&project_dir).expect("project dir");
        init_test_repo(&project_dir);

        app.add_project(project_dir.to_string_lossy().as_ref(), String::new());

        crate::app::test_support::finish_ui_jobs(&mut app);
        drain_until(&mut app, "added project status", |app| {
            app.status
                .text()
                .contains("Added project \"second-project\" to workspace")
        });

        // Flat model: an agent-less project is not a selectable sidebar row, so
        // adding one no longer moves the selection. It joins the workspace and
        // becomes reachable once it has an agent (or via the project chooser).
        let added = app
            .engine
            .projects
            .iter()
            .find(|p| p.name == "second-project")
            .expect("added project present in workspace");
        assert_eq!(
            PathBuf::from(&added.path).canonicalize().unwrap(),
            project_dir.canonicalize().unwrap()
        );
    }

    #[test]
    fn project_browser_typed_arrows_select_and_tab_applies_completion() {
        let mut app = test_app(default_bindings());
        let root = PathBuf::from(&app.engine.projects[0].path);
        let alpha = root.join("alpha");
        let alpine = root.join("alpine");
        std::fs::create_dir_all(&alpha).expect("alpha dir");
        std::fs::create_dir_all(&alpine).expect("alpine dir");
        std::fs::create_dir_all(alpha.join("child")).expect("child dir");
        let typed = root.join("al").to_string_lossy().to_string();
        app.prompt = PromptState::BrowseProjects {
            purpose: crate::app::BrowsePurpose::AddProject,
            current_dir: root.clone(),
            entries: Vec::new(),
            loading: false,
            selected: 0,
            filter: TextInput::new(),
            searching: false,
            editing_path: true,
            path_input: TextInput::with_text(typed.clone()),
            tab_completions: Vec::new(),
            tab_index: 0,
            project_chooser: crate::app::StandaloneProjectChooser::default(),
        };

        app.handle_key(KeyEvent::new(KeyCode::Down, KeyModifiers::NONE))
            .unwrap();
        crate::app::test_support::finish_ui_jobs(&mut app);
        match &app.prompt {
            PromptState::BrowseProjects {
                path_input,
                tab_completions,
                tab_index,
                ..
            } => {
                assert_eq!(tab_completions.len(), 2);
                assert_eq!(*tab_index, 0);
                assert_eq!(path_input.text, typed);
            }
            other => panic!("expected browser prompt, got {other:?}"),
        }

        app.handle_key(KeyEvent::new(KeyCode::Down, KeyModifiers::NONE))
            .unwrap();
        match &app.prompt {
            PromptState::BrowseProjects {
                path_input,
                tab_index,
                ..
            } => {
                assert_eq!(*tab_index, 1);
                assert_eq!(path_input.text, typed);
            }
            other => panic!("expected browser prompt, got {other:?}"),
        }

        app.handle_key(KeyEvent::new(KeyCode::Tab, KeyModifiers::NONE))
            .unwrap();
        crate::app::test_support::finish_ui_jobs(&mut app);
        match &app.prompt {
            PromptState::BrowseProjects {
                path_input,
                tab_completions,
                tab_index,
                ..
            } => {
                assert!(
                    path_input.text.ends_with("alpha/") || path_input.text.ends_with("alpine/")
                );
                assert_eq!(*tab_index, 0);
                if path_input.text.ends_with("alpha/") {
                    assert_eq!(tab_completions.len(), 1);
                    assert!(tab_completions[0].ends_with("child/"));
                }
            }
            other => panic!("expected browser prompt, got {other:?}"),
        }
    }

    /// The completions are read on a worker: a Tab pressed before they land
    /// still completes the path, with the first candidate, once they do.
    #[test]
    fn project_browser_tab_before_the_completions_land_applies_the_first() {
        let mut app = test_app(default_bindings());
        let root = PathBuf::from(&app.engine.projects[0].path);
        std::fs::create_dir_all(root.join("alpha")).expect("alpha dir");
        let typed = root.join("alp").to_string_lossy().to_string();
        app.prompt = PromptState::BrowseProjects {
            purpose: crate::app::BrowsePurpose::AddProject,
            current_dir: root.clone(),
            entries: Vec::new(),
            loading: false,
            selected: 0,
            filter: TextInput::new(),
            searching: false,
            editing_path: true,
            path_input: TextInput::with_text(typed.clone()),
            tab_completions: Vec::new(),
            tab_index: 0,
            project_chooser: crate::app::StandaloneProjectChooser::default(),
        };

        app.handle_key(KeyEvent::new(KeyCode::Tab, KeyModifiers::NONE))
            .unwrap();
        let PromptState::BrowseProjects { path_input, .. } = &app.prompt else {
            panic!("expected browser prompt");
        };
        assert_eq!(path_input.text, typed, "nothing applied before the answer");

        crate::app::test_support::finish_ui_jobs(&mut app);
        let PromptState::BrowseProjects { path_input, .. } = &app.prompt else {
            panic!("expected browser prompt");
        };
        assert!(path_input.text.ends_with("alpha/"), "{}", path_input.text);
    }

    #[test]
    fn project_browser_typed_up_down_select_completions_without_applying() {
        let mut app = test_app(default_bindings());
        let root = PathBuf::from(&app.engine.projects[0].path);
        app.prompt = PromptState::BrowseProjects {
            purpose: crate::app::BrowsePurpose::AddProject,
            current_dir: root,
            entries: Vec::new(),
            loading: false,
            selected: 0,
            filter: TextInput::new(),
            searching: false,
            editing_path: true,
            path_input: TextInput::with_text("/tmp/demo".to_string()),
            tab_completions: vec!["/tmp/demo/".to_string(), "/tmp/demo-two/".to_string()],
            tab_index: 1,
            project_chooser: crate::app::StandaloneProjectChooser::default(),
        };

        app.handle_key(KeyEvent::new(KeyCode::Down, KeyModifiers::NONE))
            .unwrap();
        crate::app::test_support::finish_ui_jobs(&mut app);
        match &app.prompt {
            PromptState::BrowseProjects {
                path_input,
                tab_index,
                ..
            } => {
                assert_eq!(*tab_index, 0);
                assert_eq!(path_input.text, "/tmp/demo");
            }
            other => panic!("expected browser prompt, got {other:?}"),
        }

        app.handle_key(KeyEvent::new(KeyCode::Up, KeyModifiers::NONE))
            .unwrap();

        match &app.prompt {
            PromptState::BrowseProjects {
                path_input,
                tab_completions,
                tab_index,
                ..
            } => {
                assert_eq!(tab_completions.len(), 2);
                assert_eq!(*tab_index, 1);
                assert_eq!(path_input.text, "/tmp/demo");
            }
            other => panic!("expected browser prompt, got {other:?}"),
        }
    }

    /// Completion offers the folders the browser's own list shows, so a folder
    /// reached through a symbolic link can be completed as well as browsed to.
    #[test]
    fn path_completion_offers_a_symlinked_folder_the_browser_lists() {
        let root = tempfile::tempdir().expect("root");
        let target = root.path().join("target");
        std::fs::create_dir(&target).unwrap();
        let link = root.path().join("link");
        std::os::unix::fs::symlink(&target, &link).expect("symlink to a directory");
        let typed = format!("{}/", root.path().display());

        let candidates = App::path_editor_completion_candidates(&typed);

        assert!(
            candidates.contains(&format!("{}/", link.display())),
            "the symlinked folder must be offered like the real one, got {candidates:?}"
        );
        assert!(
            candidates.contains(&format!("{}/", target.display())),
            "the real folder beside it must still be offered, got {candidates:?}"
        );
    }
    /// A second confirm while the first check is out starts no second check:
    /// it says so, and the one answer opens one dialog.
    #[test]
    fn a_second_confirm_while_a_browser_check_is_out_is_refused() {
        let mut app = test_app(default_bindings());
        let outside = tempdir().expect("outside tempdir");
        app.prompt = browser_typing(&app, outside.path());

        app.handle_key(KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE))
            .unwrap();
        app.handle_key(KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE))
            .unwrap();
        assert_eq!(app.browser_add.next, 1, "one check was started");
        crate::app::test_support::finish_ui_jobs(&mut app);
        assert!(matches!(app.prompt, PromptState::ConfirmInitRepo { .. }));
        assert!(
            app.status.text().contains("still checking"),
            "{}",
            app.status.text()
        );
    }

    #[test]
    fn project_browser_plain_folder_opens_init_repo_prompt() {
        // The flow this feature exists to open: a plain (non-repo) folder gets
        // the adopt-a-folder prompt, not a dead-end failure modal. Confirming
        // marks the shared in-flight gate; cancelling restores the browser.
        let mut app = test_app(default_bindings());
        let root = PathBuf::from(&app.engine.projects[0].path);
        let outside = tempdir().expect("outside tempdir");
        let typed = outside.path().join("plain");
        std::fs::create_dir_all(&typed).expect("typed dir");
        std::fs::create_dir_all(typed.join("node_modules")).expect("candidate dir");
        let browser = PromptState::BrowseProjects {
            purpose: crate::app::BrowsePurpose::AddProject,
            current_dir: root,
            entries: Vec::new(),
            loading: false,
            selected: 0,
            filter: TextInput::new(),
            searching: false,
            editing_path: true,
            path_input: TextInput::with_text(typed.to_string_lossy().to_string()),
            tab_completions: Vec::new(),
            tab_index: 0,
            project_chooser: crate::app::StandaloneProjectChooser::default(),
        };
        app.prompt = browser.clone();

        app.handle_key(KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE))
            .unwrap();
        // The folder is probed on a worker: the browser is still up, with a
        // busy, when the key returns.
        assert!(matches!(app.prompt, PromptState::BrowseProjects { .. }));
        assert_eq!(app.status.tone(), crate::statusline::StatusTone::Busy);
        crate::app::test_support::finish_ui_jobs(&mut app);

        let canonical = typed
            .canonicalize()
            .expect("canonical")
            .to_string_lossy()
            .to_string();
        match &app.prompt {
            PromptState::ConfirmInitRepo {
                path, candidates, ..
            } => {
                assert_eq!(path, &canonical);
                assert_eq!(candidates, &vec!["node_modules".to_string()]);
            }
            other => panic!("expected the init-repo prompt, got {other:?}"),
        }

        // Cancel restores the browser at the same location with the typed path
        // intact, not rebuilt at the start directory.
        app.resolve_confirm_init_repo(ConfirmAnswer::Cancel);
        match &app.prompt {
            PromptState::BrowseProjects {
                editing_path,
                path_input,
                ..
            } => {
                assert!(*editing_path, "cancel must keep the path editor open");
                assert_eq!(
                    path_input.text,
                    typed.to_string_lossy(),
                    "cancel must keep the typed path"
                );
            }
            other => panic!("cancel must restore the browser, got {other:?}"),
        }

        // Re-open and confirm: the shared in-flight gate is marked.
        app.prompt = PromptState::ConfirmInitRepo {
            path: canonical.clone(),
            name: String::new(),
            candidates: vec!["node_modules".to_string()],
            focus: ConfirmFocus::Confirm,
            return_prompt: Box::new(PromptState::None),
        };
        app.resolve_confirm_init_repo(ConfirmAnswer::Confirm);
        assert!(
            !app.engine
                .mark_in_flight(dux_core::engine::InFlightKey::InitialCommit(canonical)),
            "confirm must mark InFlightKey::InitialCommit"
        );
    }

    #[test]
    fn project_browser_exit_path_editor_binding_returns_to_browse_mode() {
        let mut app = test_app(default_bindings());
        let root = PathBuf::from(&app.engine.projects[0].path);
        app.prompt = PromptState::BrowseProjects {
            purpose: crate::app::BrowsePurpose::AddProject,
            current_dir: root,
            entries: Vec::new(),
            loading: false,
            selected: 0,
            filter: TextInput::new(),
            searching: false,
            editing_path: true,
            path_input: TextInput::with_text("/tmp/demo".to_string()),
            tab_completions: vec!["/tmp/demo/".to_string()],
            tab_index: 0,
            project_chooser: crate::app::StandaloneProjectChooser::default(),
        };

        app.handle_key(KeyEvent::new(KeyCode::Char('g'), KeyModifiers::CONTROL))
            .unwrap();

        match &app.prompt {
            PromptState::BrowseProjects {
                editing_path,
                path_input,
                tab_completions,
                ..
            } => {
                assert!(!*editing_path);
                assert!(path_input.is_empty());
                assert_eq!(tab_completions, &Vec::<String>::new());
            }
            other => panic!("expected browser prompt, got {other:?}"),
        }
    }

    /// A typed path is the same choice as a navigated one: in a browser opened
    /// to run a standalone agent it asks for the agent's name, and never adds
    /// the folder as a project (whose validator would refuse a plain folder
    /// anyway, which is the ordinary case here).
    #[test]
    fn typing_a_path_for_a_standalone_agent_asks_for_a_name() {
        let mut app = test_app(default_bindings());
        let folder = tempfile::tempdir().expect("folder");

        app.open_standalone_agent_browser();
        type_path_and_confirm(&mut app, folder.path());

        match &app.prompt {
            PromptState::NameStandaloneAgent { folder: picked, .. } => {
                assert_eq!(
                    *picked,
                    crate::app::StandaloneFolder::Picked(
                        folder.path().to_string_lossy().to_string()
                    )
                );
            }
            other => panic!("expected the standalone name prompt, got {other:?}"),
        }
    }

    /// The sibling half: a typed path in a browser opened to ADD A PROJECT
    /// still goes to the add-project flow, which offers to initialize a plain
    /// folder rather than running an agent in it.
    #[test]
    fn typing_a_path_for_a_project_still_adds_a_project() {
        let mut app = test_app(default_bindings());
        let folder = tempfile::tempdir().expect("folder");

        app.open_project_browser();
        type_path_and_confirm(&mut app, folder.path());

        assert!(
            matches!(app.prompt, PromptState::ConfirmInitRepo { .. }),
            "expected the add-project flow's adopt-a-folder prompt, got {:?}",
            app.prompt
        );
    }

    fn browse_state(app: &App) -> (bool, String, usize, usize) {
        let PromptState::BrowseProjects {
            entries,
            filter,
            searching,
            selected,
            ..
        } = &app.prompt
        else {
            panic!("expected the project browser, got {:?}", app.prompt);
        };
        let needle = filter.text.to_lowercase();
        let visible = entries
            .iter()
            .filter(|entry| needle.is_empty() || entry.label.to_lowercase().contains(&needle))
            .count();
        (*searching, filter.text.clone(), *selected, visible)
    }

    #[test]
    fn browse_projects_search_moves_and_escapes_in_one_press() {
        let mut app = browse_projects_app();
        begin_search(&mut app);
        type_text(&mut app, "beta");
        let (searching, filter, _, visible) = browse_state(&app);
        assert!(searching && filter == "beta");
        assert_eq!(visible, 2);

        tap(&mut app, KeyCode::Down);
        let (_, _, selected, _) = browse_state(&app);
        assert_eq!(selected, 1, "Down must move through the filtered results");

        tap(&mut app, KeyCode::Esc);
        let (searching, filter, _, visible) = browse_state(&app);
        assert!(!searching && filter.is_empty());
        assert_eq!(visible, 3);

        tap(&mut app, KeyCode::Esc);
        assert!(matches!(app.prompt, PromptState::None));
    }

    #[test]
    fn browse_projects_confirm_opens_the_highlighted_entry_while_searching() {
        let mut app = browse_projects_app();
        begin_search(&mut app);
        type_text(&mut app, "beta");
        tap(&mut app, KeyCode::Down);
        let PromptState::BrowseProjects { entries, .. } = &app.prompt else {
            panic!("expected the browser");
        };
        let target = entries[2].path.clone();
        tap(&mut app, KeyCode::Enter);
        let PromptState::BrowseProjects { current_dir, .. } = &app.prompt else {
            panic!("expected the browser to stay open on a directory");
        };
        assert_eq!(
            *current_dir, target,
            "the confirm key must open the highlighted entry, not merely end search"
        );
    }

    /// While the browser's search row is up, its footer names what each key
    /// really does there: the open key opens the highlighted entry (it does not
    /// merely end the search) and the close key clears the search. Each named
    /// key is then pressed, rebound, and does what the footer said.
    #[test]
    fn browse_projects_search_footer_names_what_its_keys_do() {
        let ctrl_alt = |n: u8| {
            crokey::KeyCombination::new(KeyCode::F(n), KeyModifiers::CONTROL | KeyModifiers::ALT)
        };
        let bindings = || {
            crate::keybindings::RuntimeBindings::new(|action| match action {
                Action::OpenEntry => vec![ctrl_alt(6)],
                Action::CloseOverlay => vec![ctrl_alt(7)],
                Action::Confirm => vec![ctrl_alt(8)],
                _ => crate::keybindings::BINDING_DEFS
                    .iter()
                    .find(|d| d.action == action)
                    .map_or_default(|d| d.default_keys.to_vec()),
            })
        };
        let press = |app: &mut App, n: u8| {
            app.handle_key(KeyEvent::new(
                KeyCode::F(n),
                KeyModifiers::CONTROL | KeyModifiers::ALT,
            ))
            .expect("handle key");
        };
        let screen = |app: &mut App| {
            let mut terminal = ratatui::Terminal::new(ratatui::backend::TestBackend::new(160, 50))
                .expect("terminal");
            terminal.draw(|frame| app.render(frame)).expect("render");
            let buf = terminal.backend().buffer().clone();
            buf.content()
                .iter()
                .map(|cell| cell.symbol().to_string())
                .collect::<Vec<_>>()
                .chunks(160)
                .map(<[std::string::String]>::concat)
                .collect::<Vec<_>>()
                .join("\n")
        };

        let mut app = browse_projects_app();
        app.bindings = bindings();
        begin_search(&mut app);
        type_text(&mut app, "beta");
        let shown = screen(&mut app);
        let open = app.bindings.label_for(Action::OpenEntry);
        let close = app.bindings.label_for(Action::CloseOverlay);
        let confirm = app.bindings.label_for(Action::Confirm);
        assert!(shown.contains(&format!("<{open}> open")), "{shown}");
        assert!(shown.contains(&format!("<{close}> clear")), "{shown}");
        assert!(
            !shown.contains(&format!("<{confirm}>")),
            "the confirm key does nothing in the browser's search row:\n{shown}"
        );

        // The close key clears the search and leaves the browser open.
        press(&mut app, 7);
        let (searching, filter, _, _) = browse_state(&app);
        assert!(!searching && filter.is_empty());

        // The open key opens the highlighted entry.
        let mut app = browse_projects_app();
        app.bindings = bindings();
        begin_search(&mut app);
        type_text(&mut app, "beta");
        let PromptState::BrowseProjects { entries, .. } = &app.prompt else {
            panic!("expected the browser");
        };
        let target = entries[1].path.clone();
        press(&mut app, 6);
        let PromptState::BrowseProjects { current_dir, .. } = &app.prompt else {
            panic!("expected the browser to stay open on a directory");
        };
        assert_eq!(*current_dir, target);
    }

    /// A confirm that arrives while another folder is still being checked names
    /// the folder it did not check as a chip.
    #[test]
    fn a_folder_not_checked_yet_is_named_as_a_chip() {
        let mut app =
            crate::app::test_support::test_app(crate::app::test_support::default_bindings());
        app.open_project_browser();
        app.browser_add.checking = Some(1);
        app.add_project_from_browser_path("  /work/repo ");
        assert_eq!(
            crate::app::test_support::chips_of_status_saying(&app, "was not checked"),
            ["/work/repo".to_string()]
        );
    }
}
