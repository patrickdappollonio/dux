//! The standalone picker's project chooser: the user's projects as folder
//! shortcuts above the folder explorer. The rows are core's
//! (`dux_core::standalone_shortcuts`); these tests cover what the terminal UI
//! does with them.

use std::path::PathBuf;

use super::modal::binding_lookup_is_suppressed;
use super::mouse_targets::cursor_from_single_line_click;
use super::{App, MouseClickTarget, OverlayMouseLayout, PromptState};
use crate::keybindings::{Action, BindingScope};
use crate::statusline::StatusTone;
use crossterm::event::KeyEvent;
use dux_core::pty::ScrollDirection;

/// The two halves of the standalone picker that can hold the keys.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum PickerHalf {
    /// The project chooser at the top.
    Chooser,
    /// The folder explorer below it.
    Explorer,
}

impl App {
    /// Give the keys to one half of the standalone picker. A chooser that is
    /// not drawn never has them.
    pub(super) fn focus_standalone_picker(&mut self, half: PickerHalf) {
        if let PromptState::BrowseProjects {
            project_chooser, ..
        } = &mut self.prompt
        {
            project_chooser.focused = half == PickerHalf::Chooser && project_chooser.is_shown();
        }
    }

    /// Whether the standalone picker's project chooser is drawn, and whether
    /// it has the keys. It is not drawn while the path editor is up.
    pub(super) fn standalone_chooser_focus(&self) -> Option<bool> {
        match &self.prompt {
            PromptState::BrowseProjects {
                project_chooser,
                editing_path: false,
                ..
            } if project_chooser.is_shown() => Some(project_chooser.focused),
            _ => None,
        }
    }

    /// A key while the standalone picker's project chooser has focus, resolved
    /// through the same scopes as the project chooser's own keys.
    pub(super) fn handle_standalone_chooser_key(&mut self, key: KeyEvent) {
        let PromptState::BrowseProjects {
            project_chooser, ..
        } = &self.prompt
        else {
            return;
        };
        let searching = project_chooser.list.searching;
        let action = if binding_lookup_is_suppressed(
            key,
            if searching {
                crate::app::modal::TextFieldFocus::Field
            } else {
                crate::app::modal::TextFieldFocus::Elsewhere
            },
            self.extended_keys,
        ) {
            None
        } else {
            self.bindings
                .lookup(&key, BindingScope::ProjectChooser)
                .or_else(|| self.bindings.lookup(&key, BindingScope::Palette))
        };
        if action == Some(Action::Confirm) {
            self.pick_standalone_chooser_entry();
            return;
        }
        let mut close = false;
        let mut explorer_key = false;
        if let PromptState::BrowseProjects {
            project_chooser, ..
        } = &mut self.prompt
        {
            match action {
                Some(Action::CloseOverlay) => {
                    if !project_chooser.list.exit_search_clearing_filter() {
                        close = true;
                    }
                }
                Some(Action::SearchToggle) if !searching => project_chooser.list.begin_search(),
                // Past the last row, the way down leads into the explorer.
                // Not mid-search, where the keys stay with the query.
                Some(Action::MoveDown) => {
                    if !project_chooser.move_cursor(ScrollDirection::Down) && !searching {
                        project_chooser.focused = false;
                    }
                }
                Some(Action::MoveUp) => {
                    project_chooser.move_cursor(ScrollDirection::Up);
                }
                _ if searching => {
                    project_chooser
                        .list
                        .edit_filter(|filter| filter.handle_key(key));
                }
                _ => explorer_key = self.bindings.lookup(&key, BindingScope::Browser).is_some(),
            }
        }
        if explorer_key {
            // A browser key pressed while it lacks the keys says where they
            // are; a warning, so it is read before the status line's text.
            let switch = self.bindings.label_for(Action::FocusNext);
            self.set_warning(format!(
                "The project list has the keys, so that key did nothing. Press {switch} to \
                 move to the folder browser, where it works.",
            ));
        }
        if close {
            self.prompt = PromptState::None;
        }
    }

    /// Pick the highlighted project shortcut: the explorer moves to its folder
    /// and takes the keys; an unpickable row says why in core's words.
    pub(super) fn pick_standalone_chooser_entry(&mut self) {
        let PromptState::BrowseProjects {
            project_chooser, ..
        } = &self.prompt
        else {
            return;
        };
        let Some(entry) = project_chooser.highlighted().cloned() else {
            return;
        };
        if !entry.is_pickable() {
            let reason = entry.pick_refusal().unwrap_or("it is not available");
            self.set_status_text(
                StatusTone::Warning,
                dux_core::status_text![
                    "Project ",
                    q(&entry.name),
                    format!(
                        " cannot be picked here: {reason}. Pick another project, or browse to a \
                         folder below."
                    )
                ],
            );
            return;
        }
        let new_dir = PathBuf::from(&entry.path);
        if let PromptState::BrowseProjects {
            current_dir,
            entries,
            loading,
            selected,
            filter,
            searching,
            project_chooser,
            ..
        } = &mut self.prompt
        {
            project_chooser.list.exit_search_clearing_filter();
            project_chooser.focused = false;
            current_dir.clone_from(&new_dir);
            entries.clear();
            *loading = true;
            *selected = 0;
            *searching = false;
            filter.clear();
        }
        self.engine.spawn_browser_entries(&new_dir);
        let add = self.bindings.label_for(Action::AddCurrentDir);
        self.set_info(dux_core::status_text![
            "The folder browser is now in project ",
            q(&entry.name),
            format!(
                "'s folder. {add} runs a standalone agent there: it uses the folder only, not the \
                 project's environment variables or startup command."
            )
        ]);
    }

    /// A click on the project chooser's `index`th visible row gives the
    /// chooser the keys and selects the row; a double click picks it.
    pub(super) fn click_standalone_chooser_item(&mut self, index: usize) {
        // Its own click target: the explorer below counts its clicks apart.
        let double_click =
            self.register_mouse_click(MouseClickTarget::StandaloneChooser, Some(index));
        if let PromptState::BrowseProjects {
            project_chooser, ..
        } = &mut self.prompt
        {
            project_chooser.focused = true;
            if index < project_chooser.visible().len() {
                project_chooser.list.selected = index;
            }
        }
        if double_click {
            self.pick_standalone_chooser_entry();
        }
    }

    /// Land the caret in the project chooser's `/`-search field. The renderer
    /// pads it with the two-cell `"/ "` prefix.
    pub(super) fn set_standalone_chooser_filter_cursor_from_mouse(&mut self, column: u16) {
        let OverlayMouseLayout::BrowseProjects {
            chooser:
                Some(crate::app::ChooserMouseLayout {
                    input: Some(input_area),
                    ..
                }),
            ..
        } = self.overlay_layout.active
        else {
            return;
        };
        if let PromptState::BrowseProjects {
            project_chooser, ..
        } = &mut self.prompt
        {
            let filter = &mut project_chooser.list.filter;
            filter.cursor =
                cursor_from_single_line_click(&filter.text, filter.cursor, input_area, 2, column);
            project_chooser.list.searching = true;
            project_chooser.focused = true;
        }
    }
}

#[cfg(test)]
mod tests {
    use std::path::PathBuf;

    use dux_core::engine::InFlightKey;
    use dux_core::standalone_shortcuts::{
        CAPTION, ProjectShortcut, ProjectShortcutList, ShortcutCheck, ShortcutState,
    };
    use ratatui::Terminal;
    use ratatui::backend::TestBackend;
    use ratatui::buffer::Buffer;
    use ratatui::crossterm::event::{
        KeyCode, KeyEvent, KeyModifiers, MouseButton, MouseEvent, MouseEventKind,
    };
    use ratatui::layout::Rect;

    use crate::app::test_support::{
        default_bindings, finish_ui_jobs, pick_standalone_folder, status_chip_names, test_app,
    };
    use crate::app::{
        App, BrowserEntry, OverlayMouseLayout, PromptState, StandaloneProjectChooser,
    };

    fn press(app: &mut App, code: KeyCode) {
        app.handle_key(KeyEvent::new(code, KeyModifiers::NONE))
            .expect("the key is handled");
    }

    fn row(id: &str, path: &str, state: ShortcutState) -> ProjectShortcut {
        ProjectShortcut {
            project_id: id.to_string(),
            name: id.to_string(),
            folder_label: format!("~/{id}"),
            path: path.to_string(),
            state,
            reason: state.reason(),
        }
    }

    /// The picker's explorer folder, and whether the chooser has the keys.
    fn explorer_and_focus(app: &App) -> (PathBuf, bool) {
        match &app.prompt {
            PromptState::BrowseProjects {
                current_dir,
                project_chooser,
                ..
            } => (current_dir.clone(), project_chooser.focused),
            other => panic!("expected the folder browser, got {other:?}"),
        }
    }

    fn buffer(app: &mut App, width: u16, height: u16) -> Buffer {
        let mut terminal = Terminal::new(TestBackend::new(width, height)).expect("terminal");
        terminal.draw(|frame| app.render(frame)).expect("render");
        terminal.backend().buffer().clone()
    }

    fn rows_of(buffer: &Buffer) -> Vec<String> {
        let width = usize::from(buffer.area.width);
        buffer
            .content()
            .chunks(width)
            .map(|cells| cells.iter().map(ratatui::buffer::Cell::symbol).collect())
            .collect()
    }

    fn screen(app: &mut App) -> String {
        rows_of(&buffer(app, 120, 40)).join("\n")
    }

    fn narrow_screen(app: &mut App) -> String {
        rows_of(&buffer(app, 80, 24)).join("\n")
    }

    fn mouse(app: &mut App, kind: MouseEventKind, column: u16, row: u16) {
        app.handle_mouse(MouseEvent {
            kind,
            column,
            row,
            modifiers: KeyModifiers::NONE,
        });
    }

    fn click(app: &mut App, column: u16, row: u16) {
        mouse(app, MouseEventKind::Down(MouseButton::Left), column, row);
    }

    /// Paint at 120x40 and return where the chooser's rows and the explorer's
    /// rows landed, and the chooser's first row on screen.
    fn rects(app: &mut App) -> (Rect, Rect, usize) {
        let _ = screen(app);
        match app.overlay_layout.active {
            OverlayMouseLayout::BrowseProjects {
                list,
                chooser: Some(chooser),
                ..
            } => (chooser.list, list, chooser.offset),
            ref other => panic!("unexpected layout {other:?}"),
        }
    }

    fn chooser(app: &App) -> &StandaloneProjectChooser {
        match &app.prompt {
            PromptState::BrowseProjects {
                project_chooser, ..
            } => project_chooser,
            other => panic!("expected the folder browser, got {other:?}"),
        }
    }

    /// Open the picker, let core's rows land, then put the explorer in a folder
    /// with one child so a click on its first row has something to open.
    fn open_with_child(app: &mut App) -> PathBuf {
        app.open_standalone_agent_browser();
        finish_ui_jobs(app);
        let scratch = dux_core::test_scratch::ScratchDir::new();
        let dir = scratch.path().to_path_buf();
        app.test_scratch_dirs.push(scratch);
        let child = dir.join("child");
        std::fs::create_dir_all(&child).expect("mkdir");
        if let PromptState::BrowseProjects {
            current_dir,
            entries,
            loading,
            selected,
            ..
        } = &mut app.prompt
        {
            current_dir.clone_from(&dir);
            *entries = vec![BrowserEntry {
                path: child,
                label: "child/".to_string(),
                is_git_repo: false,
                is_parent: false,
            }];
            *loading = false;
            *selected = 0;
        }
        dir
    }

    fn open_with_rows(app: &mut App, rows: Vec<ProjectShortcut>) {
        app.open_standalone_agent_browser();
        finish_ui_jobs(app);
        app.set_checked_project_shortcuts(&ProjectShortcutList {
            caption: CAPTION,
            rows,
        });
    }

    fn fill_explorer(app: &mut App, count: usize) {
        if let PromptState::BrowseProjects {
            entries, loading, ..
        } = &mut app.prompt
        {
            *entries = (0..count)
                .map(|n| BrowserEntry {
                    path: PathBuf::from(format!("/zz/child-{n:02}")),
                    label: format!("child-{n:02}/"),
                    is_git_repo: false,
                    is_parent: false,
                })
                .collect();
            *loading = false;
        }
    }

    fn explorer_selected(app: &App) -> usize {
        match &app.prompt {
            PromptState::BrowseProjects { selected, .. } => *selected,
            other => panic!("expected the folder browser, got {other:?}"),
        }
    }

    fn mixed_rows() -> Vec<ProjectShortcut> {
        vec![
            row(
                "taken",
                "/srv/taken",
                ShortcutState::AlreadyHasStandaloneAgent,
            ),
            row("free", "/srv/free", ShortcutState::Available),
            row("gone", "/srv/gone", ShortcutState::FolderMissing),
        ]
    }

    /// The journey: open the standalone picker with a project registered. Core's
    /// rows arrive from the worker, the chooser takes the keys, and picking the
    /// project moves the explorer to its folder and hands the keys down to it.
    #[test]
    fn picking_a_project_moves_the_explorer_to_its_folder() {
        let mut app = test_app(default_bindings());
        let project_path = PathBuf::from(&app.engine.projects[0].path);

        app.open_standalone_agent_browser();
        finish_ui_jobs(&mut app);

        let PromptState::BrowseProjects {
            project_chooser, ..
        } = &app.prompt
        else {
            panic!("expected the folder browser");
        };
        assert_eq!(project_chooser.entries.len(), 1);
        assert_eq!(project_chooser.entries[0].id, "project-1");
        assert!(project_chooser.entries[0].is_pickable());
        assert!(
            project_chooser.focused,
            "the chooser leads, so it has the keys"
        );

        press(&mut app, KeyCode::Enter);

        let (current_dir, chooser_focused) = explorer_and_focus(&app);
        assert_eq!(current_dir, project_path);
        assert!(!chooser_focused, "the explorer has the keys after a pick");
        assert!(
            matches!(
                app.prompt,
                PromptState::BrowseProjects { loading: true, .. }
            ),
            "the explorer is listing the project's folder"
        );
    }

    /// The cursor visits every row, greyed-out ones included, so they can be
    /// read at any size; a greyed-out row under the cursor never looks like a
    /// pickable selection, and picking it leaves the explorer where it was and
    /// says why in core's words.
    #[test]
    fn a_greyed_out_project_is_reachable_but_cannot_be_picked() {
        let mut app = test_app(default_bindings());
        open_with_rows(&mut app, mixed_rows());
        let (start_dir, _) = explorer_and_focus(&app);
        assert_eq!(
            chooser(&app).list.selected,
            0,
            "the cursor rests on the first row, greyed out or not"
        );

        let (chooser_list, _, _) = rects(&mut app);
        let painted = buffer(&mut app, 120, 40);
        let cell = &painted[(chooser_list.x + 4, chooser_list.y)];
        assert_ne!(
            Some(cell.bg),
            app.theme.selection_style().bg,
            "a greyed-out row under the cursor is painted like a pickable selection"
        );
        assert_eq!(
            Some(cell.bg),
            app.theme.unavailable_selection_style().bg,
            "it wears the selected-but-unavailable look"
        );

        press(&mut app, KeyCode::Enter);
        let (current_dir, chooser_focused) = explorer_and_focus(&app);
        assert_eq!(current_dir, start_dir, "the explorer did not move");
        assert!(chooser_focused);
        assert!(
            app.status.text().contains("already has a standalone agent"),
            "{}",
            app.status.text()
        );

        press(&mut app, KeyCode::Down);
        press(&mut app, KeyCode::Down);
        assert_eq!(
            chooser(&app).list.selected,
            2,
            "the last row is greyed out too"
        );
        assert!(explorer_and_focus(&app).1);
        press(&mut app, KeyCode::Down);
        assert!(
            !explorer_and_focus(&app).1,
            "down past the last row leads into the explorer"
        );
    }

    /// A search that leaves only a greyed-out row does not paint it as a
    /// pickable selection either.
    #[test]
    fn a_search_that_leaves_only_a_greyed_out_row_keeps_it_greyed() {
        let mut app = test_app(default_bindings());
        open_with_rows(&mut app, mixed_rows());
        press(&mut app, KeyCode::Char('/'));
        for ch in "taken".chars() {
            press(&mut app, KeyCode::Char(ch));
        }
        let (chooser_list, _, _) = rects(&mut app);
        let painted = buffer(&mut app, 120, 40);
        assert_ne!(
            Some(painted[(chooser_list.x + 4, chooser_list.y)].bg),
            app.theme.selection_style().bg
        );
    }

    /// The pane-focus keys move between the chooser and the explorer, and so do
    /// the movement keys at the seam between them.
    #[test]
    fn focus_moves_between_the_chooser_and_the_explorer() {
        let mut app = test_app(default_bindings());
        app.open_standalone_agent_browser();
        finish_ui_jobs(&mut app);
        assert!(explorer_and_focus(&app).1);

        press(&mut app, KeyCode::Tab);
        assert!(!explorer_and_focus(&app).1, "the focus key hands over");
        press(&mut app, KeyCode::Tab);
        assert!(explorer_and_focus(&app).1, "and hands back");

        press(&mut app, KeyCode::Down);
        assert!(
            !explorer_and_focus(&app).1,
            "down past the last project leads into the explorer"
        );
        press(&mut app, KeyCode::Up);
        assert!(
            explorer_and_focus(&app).1,
            "up from the explorer's first row leads back"
        );
    }

    /// With no projects there is no chooser, and the explorer has the keys.
    #[test]
    fn no_projects_means_no_chooser() {
        let mut app = test_app(default_bindings());
        app.engine.sessions.clear();
        app.engine.projects.clear();
        app.open_standalone_agent_browser();
        finish_ui_jobs(&mut app);

        assert!(!chooser(&app).is_shown());
        assert!(!screen(&mut app).contains("Start In A Project's Folder"));
    }

    /// One click on a row of each list is two single clicks, whichever comes
    /// first: the two lists do not count each other's clicks toward a double.
    #[test]
    fn a_click_on_each_list_is_never_a_double_click() {
        let mut app = test_app(default_bindings());
        let dir = open_with_child(&mut app);
        let (chooser_list, explorer_list, _) = rects(&mut app);
        click(&mut app, chooser_list.x + 1, chooser_list.y);
        let _ = rects(&mut app);
        click(&mut app, explorer_list.x + 1, explorer_list.y);
        assert_eq!(
            explorer_and_focus(&app).0,
            dir,
            "a single click on the explorer's first row opened it"
        );

        let mut app = test_app(default_bindings());
        let dir = open_with_child(&mut app);
        let (chooser_list, explorer_list, _) = rects(&mut app);
        click(&mut app, explorer_list.x + 1, explorer_list.y);
        let _ = rects(&mut app);
        click(&mut app, chooser_list.x + 1, chooser_list.y);
        assert_eq!(
            explorer_and_focus(&app).0,
            dir,
            "a single click on the chooser's first row picked the project"
        );
    }

    /// The chooser's own mouse paths: a click selects the row and takes the
    /// keys, a second click on it picks the project, and a click into the search
    /// field lands the caret there.
    #[test]
    fn the_chooser_answers_the_mouse() {
        let mut app = test_app(default_bindings());
        open_with_rows(&mut app, mixed_rows());
        press(&mut app, KeyCode::Tab);
        assert!(!explorer_and_focus(&app).1);

        let (chooser_list, _, _) = rects(&mut app);
        click(&mut app, chooser_list.x + 1, chooser_list.y + 1);
        assert!(
            explorer_and_focus(&app).1,
            "a click gives the chooser the keys"
        );
        assert_eq!(chooser(&app).list.selected, 1);
        assert_ne!(explorer_and_focus(&app).0, PathBuf::from("/srv/free"));

        let _ = rects(&mut app);
        click(&mut app, chooser_list.x + 1, chooser_list.y + 1);
        let (current_dir, chooser_focused) = explorer_and_focus(&app);
        assert_eq!(
            current_dir,
            PathBuf::from("/srv/free"),
            "a double click picks"
        );
        assert!(!chooser_focused);

        // The search field, once it is the thing drawn.
        press(&mut app, KeyCode::Tab);
        press(&mut app, KeyCode::Char('/'));
        press(&mut app, KeyCode::Char('f'));
        press(&mut app, KeyCode::Tab);
        assert!(!explorer_and_focus(&app).1);
        let _ = screen(&mut app);
        let OverlayMouseLayout::BrowseProjects {
            chooser: Some(layout),
            ..
        } = app.overlay_layout.active
        else {
            panic!("the chooser is drawn");
        };
        let field = layout.input.expect("the search field publishes its rect");
        click(&mut app, field.x + 2, field.y);
        assert!(
            explorer_and_focus(&app).1,
            "a click in the field takes the keys"
        );
        assert!(chooser(&app).list.searching);
        assert_eq!(
            chooser(&app).list.filter.cursor,
            0,
            "the caret lands at the click"
        );
    }

    /// Whichever half has the keys is the half the screen describes: the status
    /// line at opening says how to reach the folders rather than advertising keys
    /// the chooser does not answer, and a half without the keys shows only how to
    /// reach it.
    #[test]
    fn the_screen_describes_the_half_that_has_the_keys() {
        let mut app = test_app(default_bindings());
        app.open_standalone_agent_browser();
        let opening = app.status.text();
        finish_ui_jobs(&mut app);
        assert!(explorer_and_focus(&app).1);
        assert!(
            opening.contains("Tab") && opening.contains("project"),
            "the opening status says how the two halves are reached: {opening}"
        );

        let painted = screen(&mut app);
        assert!(painted.contains("browse there"), "{painted}");
        assert!(
            !painted.contains("run agent here"),
            "the explorer's keys are shown while it does not have them:\n{painted}"
        );
        assert!(painted.contains("<Tab> folders"), "{painted}");

        press(&mut app, KeyCode::Tab);
        let painted = screen(&mut app);
        assert!(painted.contains("run agent here"), "{painted}");
        assert!(
            !painted.contains("browse there"),
            "the chooser's keys are shown while it does not have them:\n{painted}"
        );
        assert!(painted.contains("<Tab> projects"), "{painted}");
    }

    /// The chooser is there, with the keys, in the very first frame: its rows
    /// are the projects the engine already knows, before any folder has been
    /// checked. A row not checked yet is drawn as an ordinary row and cannot be
    /// picked into a wrong outcome; the worker's answer then fills the states in
    /// without moving the cursor or the keys.
    #[test]
    fn the_chooser_has_the_keys_before_any_folder_is_checked() {
        let mut app = test_app(default_bindings());
        app.open_standalone_agent_browser();
        let (start_dir, focused) = explorer_and_focus(&app);
        assert!(
            focused,
            "the chooser has the keys before the worker answers"
        );
        assert_eq!(chooser(&app).entries.len(), 1);
        assert_eq!(
            chooser(&app).entries[0].shortcut,
            Some(ShortcutCheck::Pending)
        );
        let opening = app.status.text();
        assert!(
            opening.contains("project") && opening.contains("Tab"),
            "the opening status describes the half that has the keys: {opening}"
        );

        let painted = screen(&mut app);
        assert!(painted.contains("Start In A Project's Folder"), "{painted}");
        assert!(!painted.contains("could not be checked"), "{painted}");

        press(&mut app, KeyCode::Enter);
        assert_eq!(explorer_and_focus(&app).0, start_dir, "nothing was picked");
        assert!(
            app.status.text().contains("still being checked"),
            "{}",
            app.status.text()
        );

        finish_ui_jobs(&mut app);
        assert_eq!(
            chooser(&app).entries[0].shortcut,
            Some(ShortcutCheck::Checked(ShortcutState::Available))
        );
        assert!(
            explorer_and_focus(&app).1,
            "the answer did not move the keys"
        );
        press(&mut app, KeyCode::Enter);
        assert_ne!(
            explorer_and_focus(&app).0,
            start_dir,
            "now it can be picked"
        );
    }

    /// A key the folder browser binds, pressed while the project list has the
    /// keys, is not swallowed in silence: the status line says who has the keys
    /// and which key reaches the folder browser. A key bound to nothing stays
    /// silent.
    #[test]
    fn a_folder_browser_key_pressed_in_the_chooser_says_where_the_keys_are() {
        let mut app = test_app(default_bindings());
        app.open_standalone_agent_browser();
        finish_ui_jobs(&mut app);
        let before = app.status.text();

        press(&mut app, KeyCode::Char('z'));
        assert_eq!(app.status.text(), before, "an unbound key says nothing");

        press(&mut app, KeyCode::Char('o'));
        assert!(matches!(app.prompt, PromptState::BrowseProjects { .. }));
        let said = app.status.text();
        assert!(
            said.contains("project list has the keys") && said.contains("Tab"),
            "{said}"
        );
    }

    /// The wheel over the half without the keys hands it the keys, as a click
    /// there does, and then moves, so a notch always shows.
    #[test]
    fn the_wheel_over_a_resting_half_takes_the_keys_and_moves() {
        let mut app = test_app(default_bindings());
        open_with_rows(&mut app, many_rows());
        fill_explorer(&mut app, 60);
        let (chooser_list, explorer_list, _) = rects(&mut app);

        mouse(
            &mut app,
            MouseEventKind::ScrollDown,
            explorer_list.x + 1,
            explorer_list.y + 1,
        );
        assert!(!explorer_and_focus(&app).1, "the explorer took the keys");
        assert_eq!(explorer_selected(&app), 3);

        mouse(
            &mut app,
            MouseEventKind::ScrollDown,
            chooser_list.x + 1,
            chooser_list.y,
        );
        assert!(explorer_and_focus(&app).1, "the chooser took the keys back");
        assert_eq!(chooser(&app).list.selected, 3);
    }

    /// The wheel never moves the explorer's cursor past its last entry, and does
    /// nothing to it while the path editor is up, in the Add Project browser as
    /// in this one.
    #[test]
    fn the_wheel_keeps_the_explorer_cursor_on_a_real_row() {
        let mut app = test_app(default_bindings());
        app.execute_command("add-project").expect("opens");
        finish_ui_jobs(&mut app);
        fill_explorer(&mut app, 2);
        let _ = screen(&mut app);
        let OverlayMouseLayout::BrowseProjects { list, .. } = app.overlay_layout.active else {
            panic!("the browser is drawn");
        };
        for _ in 0..4 {
            mouse(&mut app, MouseEventKind::ScrollDown, list.x + 1, list.y);
        }
        assert_eq!(explorer_selected(&app), 1, "the cursor left the entries");

        if let PromptState::BrowseProjects {
            selected,
            editing_path,
            tab_completions,
            ..
        } = &mut app.prompt
        {
            *selected = 0;
            *editing_path = true;
            *tab_completions = (0..40).map(|n| format!("/zz/c{n:02}/")).collect();
        }
        let _ = screen(&mut app);
        let OverlayMouseLayout::BrowseProjects { list, .. } = app.overlay_layout.active else {
            panic!("the browser is drawn");
        };
        for _ in 0..4 {
            mouse(&mut app, MouseEventKind::ScrollDown, list.x + 1, list.y + 1);
        }
        assert_eq!(
            explorer_selected(&app),
            0,
            "the wheel moved the hidden selection under the path editor"
        );
    }

    /// A search matches what the rows show: the folder as written on the row,
    /// not the absolute path behind it.
    #[test]
    fn a_search_matches_the_folder_the_row_shows() {
        let mut app = test_app(default_bindings());
        open_with_rows(&mut app, mixed_rows());
        press(&mut app, KeyCode::Char('/'));
        for ch in "~/free".chars() {
            press(&mut app, KeyCode::Char(ch));
        }
        assert_eq!(
            chooser(&app).visible().len(),
            1,
            "the text on the row finds it"
        );

        let mut app = test_app(default_bindings());
        open_with_rows(&mut app, mixed_rows());
        press(&mut app, KeyCode::Char('/'));
        for ch in "srv".chars() {
            press(&mut app, KeyCode::Char(ch));
        }
        assert_eq!(
            chooser(&app).visible().len(),
            0,
            "a part of the path no row shows matched"
        );
    }

    fn many_rows() -> Vec<ProjectShortcut> {
        (0..30)
            .map(|n| {
                row(
                    &format!("service-{n:02}"),
                    &format!("/srv/service-{n:02}"),
                    ShortcutState::Available,
                )
            })
            .collect()
    }

    /// The chooser keeps its scroll position when the keys leave it.
    #[test]
    fn the_chooser_keeps_its_place_when_focus_leaves() {
        let mut app = test_app(default_bindings());
        open_with_rows(&mut app, many_rows());
        for _ in 0..20 {
            press(&mut app, KeyCode::Down);
        }
        let (_, _, focused_offset) = rects(&mut app);
        assert!(focused_offset > 0, "the list scrolled");

        press(&mut app, KeyCode::Tab);
        assert!(!explorer_and_focus(&app).1);
        let (_, _, resting_offset) = rects(&mut app);
        assert_eq!(resting_offset, focused_offset, "the list snapped back");
    }

    /// The wheel moves through the chooser's rows, and through the project
    /// chooser modal's, which shares its drawing.
    #[test]
    fn the_wheel_scrolls_both_project_choosers() {
        let mut app = test_app(default_bindings());
        open_with_rows(&mut app, many_rows());
        let (chooser_list, _, _) = rects(&mut app);
        mouse(
            &mut app,
            MouseEventKind::ScrollDown,
            chooser_list.x + 1,
            chooser_list.y,
        );
        assert!(chooser(&app).list.selected > 0, "the wheel did nothing");
        mouse(
            &mut app,
            MouseEventKind::ScrollUp,
            chooser_list.x + 1,
            chooser_list.y,
        );
        assert_eq!(chooser(&app).list.selected, 0);

        let mut app = test_app(default_bindings());
        let mut second = app.engine.projects[0].clone();
        second.id = "project-2".to_string();
        second.name = "second".to_string();
        app.engine.projects.push(second);
        app.execute_command("new-agent").expect("the chooser opens");
        let _ = screen(&mut app);
        let OverlayMouseLayout::PickProject { list, .. } = app.overlay_layout.active else {
            panic!("the project chooser is drawn");
        };
        mouse(&mut app, MouseEventKind::ScrollDown, list.x + 1, list.y);
        let PromptState::PickProject { list, .. } = &app.prompt else {
            panic!("the project chooser is open");
        };
        assert_eq!(list.selected, 1, "the wheel did nothing");
    }

    /// A worker that stops before answering leaves the rows listed, greyed out as
    /// unchecked and impossible to pick, and says so. An answer or a failure that
    /// belongs to a picker since closed says nothing.
    #[test]
    fn a_shortcut_worker_that_fails_says_so_and_only_to_its_own_picker() {
        let mut app = test_app(default_bindings());
        crate::app::ui_jobs::fail_next_quiet_spawn();
        app.open_standalone_agent_browser();
        finish_ui_jobs(&mut app);

        assert!(chooser(&app).is_shown(), "the projects stay listed");
        assert_eq!(
            chooser(&app).entries[0].shortcut,
            Some(ShortcutCheck::Failed)
        );
        assert!(!chooser(&app).entries[0].is_pickable());
        assert_eq!(app.status.tone(), crate::statusline::StatusTone::Warning);
        assert!(screen(&mut app).contains("could not be checked"));
        let (start_dir, _) = explorer_and_focus(&app);
        press(&mut app, KeyCode::Enter);
        assert_eq!(explorer_and_focus(&app).0, start_dir);

        // The same failure arriving for a picker the user has closed.
        let mut app = test_app(default_bindings());
        app.open_standalone_agent_browser();
        finish_ui_jobs(&mut app);
        let instance = app.browser_add.instance;
        press(&mut app, KeyCode::Esc);
        assert!(matches!(app.prompt, PromptState::None));
        let before = app.status.text();
        app.finish_standalone_shortcut_check(instance, None);
        assert_eq!(
            app.status.text(),
            before,
            "a closed picker was warned about"
        );
    }

    /// At 80x24: the caption wraps rather than being cut, a folder is shown
    /// whole where it fits, a greyed-out row's reason never squeezes a row past
    /// the modal, the way between the halves is still named, and every row can be
    /// reached.
    #[test]
    fn the_picker_holds_up_on_a_narrow_screen() {
        let mut app = test_app(default_bindings());
        open_with_rows(&mut app, mixed_rows());

        let painted = narrow_screen(&mut app);
        assert!(
            painted.contains("environment") && painted.contains("startup command."),
            "the caption is cut:\n{painted}"
        );
        assert!(painted.contains("~/free"), "the folder is cut:\n{painted}");
        assert!(
            painted.contains("folders"),
            "no way between halves:\n{painted}"
        );
        for line in painted.lines() {
            assert_eq!(line.chars().count(), 80, "a row overflowed: {line}");
        }

        assert!(
            painted.contains("already has a standalone agent"),
            "the reason is cut:\n{painted}"
        );
        assert!(
            painted.contains("browse there"),
            "the key that acts is gone from the chooser's footer:\n{painted}"
        );

        // Every row, the greyed-out ones included, can be brought on screen.
        let mut seen = String::new();
        for _ in 0..3 {
            seen.push_str(&narrow_screen(&mut app));
            press(&mut app, KeyCode::Down);
        }
        assert!(seen.contains("folder missing"), "{seen}");

        // The last press went down past the last row, into the explorer, whose
        // half now names the way back up and still names the key that acts.
        assert!(!explorer_and_focus(&app).1);
        let painted = narrow_screen(&mut app);
        assert!(
            painted.contains("<Tab> projects"),
            "no way back up:\n{painted}"
        );
        assert!(
            painted.contains("run agent here"),
            "the key that acts is gone from the explorer's footer:\n{painted}"
        );
    }

    /// The caption is the sentence that says a shortcut brings the folder and
    /// nothing else, so it is whole wherever the terminal can hold it over one
    /// list row, and where it cannot it ends in an ellipsis rather than stopping
    /// mid-sentence.
    #[test]
    fn the_caption_is_whole_or_visibly_cut_on_short_and_narrow_screens() {
        for (width, height) in [(80, 16), (50, 20), (40, 24)] {
            let mut app = test_app(default_bindings());
            open_with_rows(&mut app, mixed_rows());
            let painted = rows_of(&buffer(&mut app, width, height)).join("\n");
            assert!(
                painted.contains("Uses the") && painted.contains("command."),
                "the caption is cut at {width}x{height}:\n{painted}"
            );
            assert!(
                painted.contains("taken") || painted.contains("free") || painted.contains("gone"),
                "no project row is left at {width}x{height}:\n{painted}"
            );
            assert!(
                painted.contains("Standalone Agent In"),
                "the explorer is gone at {width}x{height}:\n{painted}"
            );
        }

        let mut app = test_app(default_bindings());
        open_with_rows(&mut app, mixed_rows());
        let painted = rows_of(&buffer(&mut app, 80, 14));
        let caption: Vec<&String> = painted
            .iter()
            .filter(|row| row.contains("Uses the project"))
            .collect();
        assert_eq!(
            caption.len(),
            1,
            "no caption at 80x14:\n{}",
            painted.join("\n")
        );
        assert!(
            caption[0].contains('…'),
            "the caption stops mid-sentence at 80x14: {}",
            caption[0]
        );
    }

    /// The header's first line follows the caption's rules: on a narrow screen it
    /// wraps, keeping the count of available projects, and where there is no row
    /// to wrap into it ends in an ellipsis rather than stopping at the border.
    #[test]
    fn the_count_line_wraps_or_is_visibly_cut_on_narrow_screens() {
        for (width, height) in [(60, 20), (50, 20)] {
            let mut app = test_app(default_bindings());
            open_with_rows(&mut app, mixed_rows());
            let painted = rows_of(&buffer(&mut app, width, height)).join("\n");
            assert!(
                painted.contains("available)."),
                "the count line is cut at {width}x{height}:\n{painted}"
            );
            assert!(
                painted.contains("Uses the") && painted.contains("command."),
                "the caption is cut at {width}x{height}:\n{painted}"
            );
            assert!(
                painted.contains("taken") || painted.contains("free") || painted.contains("gone"),
                "no project row is left at {width}x{height}:\n{painted}"
            );
            assert!(
                painted.contains("Standalone Agent In"),
                "the explorer is gone at {width}x{height}:\n{painted}"
            );
        }

        let mut app = test_app(default_bindings());
        open_with_rows(&mut app, mixed_rows());
        let painted = rows_of(&buffer(&mut app, 50, 14));
        let count = painted
            .iter()
            .find(|row| row.contains("Pick a project"))
            .unwrap_or_else(|| panic!("no count line at 50x14:\n{}", painted.join("\n")));
        assert!(
            count.contains('…'),
            "the count line stops at the border at 50x14: {count}"
        );
    }

    /// On a short terminal the picker's own status wraps to a second row and the
    /// footer grows to three; the picker ends above it rather than drawing its last border over
    /// the key hints.
    #[test]
    fn the_picker_stays_off_the_footer_on_a_short_screen() {
        for (width, height) in [(100, 15), (80, 15), (60, 15)] {
            let mut app = test_app(default_bindings());
            open_with_rows(&mut app, mixed_rows());
            let painted = rows_of(&buffer(&mut app, width, height));
            let (above, footer) = painted.split_at(painted.len() - 3);
            assert!(
                !footer[2].trim().is_empty(),
                "the picker's own status no longer wraps at {width}x{height}:\n{}",
                painted.join("\n")
            );
            assert!(
                above.iter().any(|row| row.contains("<Tab> folders")),
                "the picker's last row is not above the footer at {width}x{height}:\n{}",
                painted.join("\n")
            );
            assert!(
                !footer.iter().any(|row| row.contains(['╰', '╯', '│'])),
                "the picker is drawn over the footer at {width}x{height}:\n{}",
                painted.join("\n")
            );
        }
    }

    /// The header states how many projects are available only once their folders
    /// have been checked: a number given before that could drop a moment later.
    #[test]
    fn the_count_waits_for_the_folders_to_be_checked() {
        let mut app = test_app(default_bindings());
        app.open_standalone_agent_browser();
        let pending = screen(&mut app);
        assert!(
            pending.contains("Pick a project to browse to its folder."),
            "{pending}"
        );
        assert!(!pending.contains("available"), "{pending}");

        finish_ui_jobs(&mut app);
        let checked = screen(&mut app);
        assert!(checked.contains("(1 available)"), "{checked}");

        let mut app = test_app(default_bindings());
        crate::app::ui_jobs::fail_next_quiet_spawn();
        app.open_standalone_agent_browser();
        finish_ui_jobs(&mut app);
        assert!(!screen(&mut app).contains("available"));
    }

    /// The explorer's footer says what its commit key does in this picker: it
    /// runs an agent here. The Add Project browser keeps its own words.
    #[test]
    fn the_explorer_footer_names_what_the_key_does_in_each_browser() {
        let mut app = test_app(default_bindings());
        app.open_standalone_agent_browser();
        finish_ui_jobs(&mut app);
        press(&mut app, KeyCode::Tab);
        let painted = screen(&mut app);
        assert!(painted.contains("<o> run agent here"), "{painted}");
        assert!(!painted.contains("add current"), "{painted}");

        let mut app = test_app(default_bindings());
        app.execute_command("add-project").expect("opens");
        finish_ui_jobs(&mut app);
        assert!(screen(&mut app).contains("<o> add current"));
    }

    /// With no greyed-out row among those shown, no room is set aside for a
    /// reason: the folder takes it.
    #[test]
    fn a_reason_takes_room_only_when_a_greyed_out_row_is_shown() {
        let mut app = test_app(default_bindings());
        open_with_rows(
            &mut app,
            vec![
                row("free", "/srv/free", ShortcutState::Available),
                row(
                    "taken",
                    "/srv/taken",
                    ShortcutState::AlreadyHasStandaloneAgent,
                ),
            ],
        );
        if let PromptState::BrowseProjects {
            project_chooser, ..
        } = &mut app.prompt
        {
            project_chooser.entries[0].shown_folder =
                "~/work/clients/acme/services/free".to_string();
        }
        press(&mut app, KeyCode::Char('/'));
        for ch in "free".chars() {
            press(&mut app, KeyCode::Char(ch));
        }
        let painted = narrow_screen(&mut app);
        assert!(
            painted.contains("~/work/clients/acme/services/free"),
            "the folder is cut though nothing else needs the room:\n{painted}"
        );
    }

    /// The name step the palette command opens: a generated name, the folder it
    /// gives under the field, and a button on to the folder browser.
    #[test]
    fn new_standalone_agent_asks_for_a_name_and_names_the_folder_dux_creates() {
        let mut app = test_app(default_bindings());
        app.engine
            .config
            .defaults
            .enable_randomized_pet_name_by_default = true;
        app.execute_command("new-standalone-agent").expect("opens");
        let PromptState::NameStandaloneAgent {
            folder,
            input,
            focus,
            ..
        } = &app.prompt
        else {
            panic!("expected the name step, got {:?}", app.prompt);
        };
        assert_eq!(*folder, crate::app::StandaloneFolder::New);
        assert_eq!(*focus, crate::app::NameStandaloneAgentFocus::Input);
        assert!(
            dux_core::git::is_valid_agent_name(&input.text),
            "a generated name: {:?}",
            input.text
        );
        if let PromptState::NameStandaloneAgent { input, .. } = &mut app.prompt {
            input.set_text("talk-to-me".to_string());
        }
        let text = screen(&mut app);
        assert!(text.contains("New standalone agent"), "{text}");
        assert!(text.contains("[x] Use randomized pet name"), "{text}");
        assert!(text.contains("agents/talk-to-me"), "{text}");
        // The dialog wraps the sentence where the scratch folder's path length
        // decides, so it is read as the modal's words across line breaks.
        let drawn = buffer(&mut app, 120, 40);
        let words = crate::app::test_support::modal_words(&app, &drawn);
        assert!(words.contains("dux creates the folder."), "{words}");
        assert!(text.contains("Use an existing folder or project"), "{text}");
        let planned = app
            .planned_standalone_agent_create()
            .expect("the prompt is open")
            .expect("a valid name is planned");
        assert!(matches!(
            planned.0,
            dux_core::worker::CreateAgentRequest::StandaloneInNewFolder { ref title, .. }
                if title == "talk-to-me"
        ));
    }

    /// With the random pet-name default off, the name starts empty, as every
    /// other new-agent name field does.
    #[test]
    fn new_standalone_agent_starts_with_no_name_when_pet_names_are_off() {
        let mut app = test_app(default_bindings());
        app.engine
            .config
            .defaults
            .enable_randomized_pet_name_by_default = false;
        app.execute_command("new-standalone-agent").expect("opens");
        let PromptState::NameStandaloneAgent { input, .. } = &app.prompt else {
            panic!("expected the name step, got {:?}", app.prompt);
        };
        assert_eq!(input.text, "");
        let text = screen(&mut app);
        assert!(text.contains("[ ] Use randomized pet name"), "{text}");
    }

    /// The standalone name step's pet name box works as the project dialog's:
    /// ticking it fills a fresh pet name, unticking it clears a name it put there
    /// and keeps one the user typed, and neither changes the config setting.
    #[test]
    fn the_standalone_pet_name_box_fills_and_clears_only_its_own_name() {
        let mut app = test_app(default_bindings());
        app.engine
            .config
            .defaults
            .enable_randomized_pet_name_by_default = false;
        app.execute_command("new-standalone-agent").expect("opens");
        let typed = |app: &App| match &app.prompt {
            PromptState::NameStandaloneAgent { input, .. } => input.text.clone(),
            other => panic!("expected the name step, got {other:?}"),
        };

        press(&mut app, KeyCode::Tab);
        press(&mut app, KeyCode::Char(' '));
        let generated = typed(&app);
        assert!(
            dux_core::git::is_valid_agent_name(&generated),
            "ticking fills a pet name: {generated:?}"
        );
        assert!(screen(&mut app).contains("[x] Use randomized pet name"));
        press(&mut app, KeyCode::Char(' '));
        assert_eq!(
            typed(&app),
            "",
            "unticking clears the name the box put there"
        );

        press(&mut app, KeyCode::Char(' '));
        if let PromptState::NameStandaloneAgent { input, .. } = &mut app.prompt {
            input.set_text("mine".to_string());
        }
        press(&mut app, KeyCode::Char(' '));
        assert_eq!(typed(&app), "mine", "unticking keeps a name the user typed");
        assert!(
            !app.engine
                .config
                .defaults
                .enable_randomized_pet_name_by_default,
            "the box never changes the setting"
        );
    }

    /// Naming an agent for a folder the user picked has no pet name box: an empty
    /// name there means the folder's own.
    #[test]
    fn the_picked_folder_name_step_has_no_pet_name_box() {
        let mut app = test_app(default_bindings());
        app.engine
            .config
            .defaults
            .enable_randomized_pet_name_by_default = true;
        let picked = tempfile::tempdir().expect("a folder");
        app.open_standalone_agent_name_prompt(picked.path().to_string_lossy().to_string());
        let text = screen(&mut app);
        assert!(!text.contains("Use randomized pet name"), "{text}");
    }

    /// An empty name keeps the step open and says why: the folder is named after
    /// the agent.
    #[test]
    fn new_standalone_agent_refuses_an_empty_name_and_stays_open() {
        let mut app = test_app(default_bindings());
        app.execute_command("new-standalone-agent").expect("opens");
        if let PromptState::NameStandaloneAgent { input, .. } = &mut app.prompt {
            input.set_text(String::new());
        }
        press(&mut app, KeyCode::Enter);
        assert!(matches!(
            app.prompt,
            PromptState::NameStandaloneAgent { .. }
        ));
        assert!(app.status.text().contains("Give the agent a name first"));
    }

    /// Moving focus to the button and pressing it opens today's folder browser.
    #[test]
    fn new_standalone_agent_leads_on_to_the_folder_browser() {
        let mut app = test_app(default_bindings());
        app.execute_command("new-standalone-agent").expect("opens");
        press(&mut app, KeyCode::Tab);
        press(&mut app, KeyCode::Tab);
        let PromptState::NameStandaloneAgent { focus, .. } = &app.prompt else {
            panic!("expected the name step, got {:?}", app.prompt);
        };
        assert_eq!(
            *focus,
            crate::app::NameStandaloneAgentFocus::UseExistingFolder
        );
        press(&mut app, KeyCode::Enter);
        assert!(
            matches!(app.prompt, PromptState::BrowseProjects { .. }),
            "expected the folder browser, got {:?}",
            app.prompt
        );
    }

    fn planned_provider(app: &App) -> String {
        let (request, _) = app
            .planned_standalone_agent_create()
            .expect("a create is being planned")
            .expect("the plan is accepted");
        match request {
            dux_core::worker::CreateAgentRequest::Standalone { provider, .. }
            | dux_core::worker::CreateAgentRequest::StandaloneInNewFolder { provider, .. } => {
                provider.as_str().to_string()
            }
            other => panic!("expected a standalone create, got {other:?}"),
        }
    }

    /// After the name, both paths ask which provider the agent runs, starting on
    /// the global default so pressing on changes nothing from before, and the
    /// provider moved to is the one the create carries. Closing the question
    /// creates nothing.
    #[test]
    fn a_standalone_agent_runs_the_provider_chosen_after_its_name() {
        let picked = tempfile::tempdir().expect("a folder");
        for folder in [
            crate::app::StandaloneFolder::New,
            crate::app::StandaloneFolder::Picked(picked.path().to_string_lossy().to_string()),
        ] {
            let mut app = test_app(default_bindings());
            let default = app.engine.config.default_provider().as_str().to_string();
            app.prompt = PromptState::NameStandaloneAgent {
                folder: folder.clone(),
                input: crate::app::text_input::TextInput::new(),
                randomize_name: false,
                randomized_name: None,
                focus: crate::app::NameStandaloneAgentFocus::Input,
            };
            if let PromptState::NameStandaloneAgent { input, .. } = &mut app.prompt {
                input.set_text("talk-to-me".to_string());
            }
            press(&mut app, KeyCode::Enter);

            let text = screen(&mut app);
            assert!(text.contains("talk-to-me"), "{folder:?}: {text}");
            assert_eq!(planned_provider(&app), default, "{folder:?}");
            press(&mut app, KeyCode::Down);
            let chosen = planned_provider(&app);
            assert_ne!(chosen, default, "{folder:?}");

            press(&mut app, KeyCode::Esc);
            assert!(matches!(app.prompt, PromptState::None), "{folder:?}");
            assert!(
                !app.engine
                    .is_in_flight(&dux_core::engine::InFlightKey::CreateAgent),
                "{folder:?}: closing the question creates nothing"
            );
        }
    }

    /// An unconfigured global default falls back to `claude` instead of
    /// appearing in the picker or running a program of its own name.
    #[test]
    fn a_standalone_agent_with_an_unconfigured_default_falls_back_to_claude() {
        let mut app = test_app(default_bindings());
        app.engine.config.defaults.provider = "my-wrapper".to_string();
        assert!(
            app.engine.config.providers.commands.len() >= 2
                && !app
                    .engine
                    .config
                    .providers
                    .commands
                    .contains_key("my-wrapper")
        );
        app.prompt = PromptState::NameStandaloneAgent {
            folder: crate::app::StandaloneFolder::New,
            input: crate::app::text_input::TextInput::new(),
            randomize_name: false,
            randomized_name: None,
            focus: crate::app::NameStandaloneAgentFocus::Input,
        };
        if let PromptState::NameStandaloneAgent { input, .. } = &mut app.prompt {
            input.set_text("talk-to-me".to_string());
        }
        press(&mut app, KeyCode::Enter);

        assert_eq!(planned_provider(&app), "claude");
        let text = screen(&mut app);
        assert!(!text.contains("my-wrapper"), "{text}");
    }

    fn ask_provider_for_new_folder(app: &mut App, name: &str) {
        app.prompt = PromptState::NameStandaloneAgent {
            folder: crate::app::StandaloneFolder::New,
            input: crate::app::text_input::TextInput::new(),
            randomize_name: false,
            randomized_name: None,
            focus: crate::app::NameStandaloneAgentFocus::Input,
        };
        if let PromptState::NameStandaloneAgent { input, .. } = &mut app.prompt {
            input.set_text(name.to_string());
        }
        press(app, KeyCode::Enter);
        assert!(
            matches!(app.prompt, PromptState::ChangeAgentProvider(_)),
            "the provider question is open"
        );
    }

    /// The question's path line is the folder the engine creates, which spells a
    /// `/` in the name as `-`.
    #[test]
    fn the_provider_question_names_the_folder_dux_creates() {
        let mut app = test_app(default_bindings());
        ask_provider_for_new_folder(&mut app, "feat/x");

        let created = dux_core::agent_folders::folder_path_for(
            &app.engine.standalone_agents_root(),
            "feat/x",
        );
        let PromptState::ChangeAgentProvider(prompt) = &app.prompt else {
            unreachable!()
        };
        assert_eq!(prompt.worktree_path, created.to_string_lossy());
    }

    /// A confirm the engine refuses (here the chosen provider left the config
    /// while the question was open) goes back to the name with what was typed,
    /// and creates nothing.
    #[test]
    fn a_refused_provider_choice_keeps_the_typed_name() {
        let mut app = test_app(default_bindings());
        ask_provider_for_new_folder(&mut app, "talk-to-me");
        press(&mut app, KeyCode::Down);
        let chosen = planned_provider(&app);
        app.engine.config.providers.commands.shift_remove(&chosen);

        press(&mut app, KeyCode::Enter);

        match &app.prompt {
            PromptState::NameStandaloneAgent { input, folder, .. } => {
                assert_eq!(input.text, "talk-to-me");
                assert_eq!(*folder, crate::app::StandaloneFolder::New);
            }
            other => panic!("expected the name prompt back, got {other:?}"),
        }
        assert!(app.status.text().contains(&chosen), "{}", app.status.text());
        assert!(
            !app.engine
                .is_in_flight(&dux_core::engine::InFlightKey::CreateAgent)
        );
    }

    /// Coming back to the name step after a refused provider choice keeps the
    /// pet name box as it was, so unticking it still clears the name it made.
    #[test]
    fn a_refused_provider_choice_keeps_the_pet_name_box() {
        let mut app = test_app(default_bindings());
        app.engine
            .config
            .defaults
            .enable_randomized_pet_name_by_default = true;
        app.execute_command("new-standalone-agent").expect("opens");
        let PromptState::NameStandaloneAgent { input, .. } = &app.prompt else {
            panic!("expected the name step, got {:?}", app.prompt);
        };
        let generated = input.text.clone();
        press(&mut app, KeyCode::Enter);
        press(&mut app, KeyCode::Down);
        let chosen = planned_provider(&app);
        app.engine.config.providers.commands.shift_remove(&chosen);
        press(&mut app, KeyCode::Enter);

        assert_name_step(&app, &generated);
        assert!(screen(&mut app).contains("[x] Use randomized pet name"));
        press(&mut app, KeyCode::Tab);
        press(&mut app, KeyCode::Char(' '));
        assert_name_step(&app, "");
    }

    /// A name the engine refuses before anything is asked (here a picked folder
    /// given as a relative path) leaves the name step open with what was typed.
    #[test]
    fn a_name_the_engine_refuses_stays_in_the_name_step() {
        let mut app = test_app(default_bindings());
        app.prompt = PromptState::NameStandaloneAgent {
            folder: crate::app::StandaloneFolder::Picked("notes".to_string()),
            input: crate::app::text_input::TextInput::new(),
            randomize_name: false,
            randomized_name: None,
            focus: crate::app::NameStandaloneAgentFocus::Input,
        };
        if let PromptState::NameStandaloneAgent { input, .. } = &mut app.prompt {
            input.set_text("talk-to-me".to_string());
        }
        press(&mut app, KeyCode::Enter);

        match &app.prompt {
            PromptState::NameStandaloneAgent { input, folder, .. } => {
                assert_eq!(input.text, "talk-to-me");
                assert_eq!(
                    *folder,
                    crate::app::StandaloneFolder::Picked("notes".to_string())
                );
            }
            other => panic!("expected the name prompt kept, got {other:?}"),
        }
        assert!(
            app.status
                .text()
                .starts_with("Could not create the standalone agent: "),
            "{}",
            app.status.text()
        );
    }

    /// A create the worker refuses after the question closed (a folder of that
    /// name is already there) reopens the name step with what was typed.
    #[test]
    fn a_create_the_worker_refuses_reopens_the_name_step() {
        let mut app = test_app(default_bindings());
        let folder = dux_core::agent_folders::folder_path_for(
            &app.engine.standalone_agents_root(),
            "talk-to-me",
        );
        std::fs::create_dir_all(&folder).expect("the folder is already there");
        ask_provider_for_new_folder(&mut app, "talk-to-me");
        press(&mut app, KeyCode::Enter);
        assert!(matches!(app.prompt, PromptState::None));

        hand_back_until(&mut app, |event| {
            matches!(
                event,
                dux_core::worker::WorkerEvent::CreateAgentFailed { .. }
            )
        });
        app.drain_events();

        assert_name_step(&app, "talk-to-me");
        assert!(
            app.status.text().contains("already there"),
            "{}",
            app.status.text()
        );
    }

    /// Waits for the create's worker events up to and including the first that
    /// `last` matches, and queues them again so one drain takes them all.
    fn hand_back_until(app: &mut App, last: impl Fn(&dux_core::worker::WorkerEvent) -> bool) {
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(30);
        let mut held = Vec::new();
        loop {
            assert!(
                std::time::Instant::now() < deadline,
                "the worker never answered"
            );
            match app.engine.worker_rx.try_recv() {
                Ok(event) => {
                    let done = last(&event);
                    held.push(event);
                    if done {
                        break;
                    }
                }
                Err(_) => std::thread::sleep(std::time::Duration::from_millis(5)),
            }
        }
        for event in held {
            app.engine.worker_tx.send(event).unwrap();
        }
    }

    fn assert_name_step(app: &App, typed: &str) {
        match &app.prompt {
            PromptState::NameStandaloneAgent { input, folder, .. } => {
                assert_eq!(input.text, typed);
                assert_eq!(*folder, crate::app::StandaloneFolder::New);
            }
            other => panic!("expected the name prompt back, got {other:?}"),
        }
    }

    /// The engine refuses a create while another one runs with a status, not an
    /// error, and the name step comes back on that refusal too.
    #[test]
    fn a_create_refused_while_another_runs_keeps_the_typed_name() {
        let mut app = test_app(default_bindings());
        ask_provider_for_new_folder(&mut app, "talk-to-me");
        app.engine
            .mark_in_flight(dux_core::engine::InFlightKey::CreateAgent);

        press(&mut app, KeyCode::Enter);

        assert_name_step(&app, "talk-to-me");
        assert_eq!(
            app.status.text(),
            dux_core::operations::CREATE_IN_FLIGHT_REFUSAL
        );
    }

    /// A refusal that arrives while the user has another dialog open leaves that
    /// dialog alone, and the name step comes back once it closes.
    #[test]
    fn a_worker_refusal_behind_another_dialog_waits_for_it_to_close() {
        let mut app = test_app(default_bindings());
        let folder = dux_core::agent_folders::folder_path_for(
            &app.engine.standalone_agents_root(),
            "talk-to-me",
        );
        std::fs::create_dir_all(&folder).expect("the folder is already there");
        ask_provider_for_new_folder(&mut app, "talk-to-me");
        press(&mut app, KeyCode::Enter);
        app.prompt = PromptState::Command {
            input: crate::app::text_input::TextInput::new(),
            selected: 0,
        };

        hand_back_until(&mut app, |event| {
            matches!(
                event,
                dux_core::worker::WorkerEvent::CreateAgentFailed { .. }
            )
        });
        app.drain_events();
        assert!(
            matches!(app.prompt, PromptState::Command { .. }),
            "{:?}",
            app.prompt
        );

        // The user dismisses the refusal's sentence before the dialog closes.
        while app.status.text().contains("already there") {
            let shown = app.status.showing().expect("a message on the line");
            assert!(app.status.clear_shown(&shown, std::time::Instant::now()));
        }
        assert!(
            !app.status.text().contains("already there"),
            "{}",
            app.status.text()
        );

        app.prompt = PromptState::None;
        app.prepare_run_tick();
        assert_name_step(&app, "talk-to-me");
        assert!(
            app.status.text().contains("already there"),
            "the name step comes back with why: {}",
            app.status.text()
        );
    }

    /// A create refused while a dialog is open and a later one refused once it
    /// closed both come back to their name steps, the later first, so neither
    /// loses what was typed.
    #[test]
    fn every_refused_create_comes_back_to_its_name_step() {
        let mut app = test_app(default_bindings());
        let refuse = |app: &mut App, op_id: &str, name: &str| {
            app.standalone_create = Some(crate::app::StandaloneCreate {
                op_id: op_id.to_string(),
                folder: crate::app::StandaloneFolder::New,
                name: name.to_string(),
                randomized_name: None,
            });
            app.standalone_create_refused(op_id);
        };
        app.prompt = PromptState::Command {
            input: crate::app::text_input::TextInput::new(),
            selected: 0,
        };
        refuse(&mut app, "op-first", "first-name");
        app.prompt = PromptState::None;
        refuse(&mut app, "op-second", "second-name");
        assert_name_step(&app, "second-name");

        app.prompt = PromptState::None;
        app.prepare_run_tick();
        assert_name_step(&app, "first-name");
    }

    /// A create whose provider cannot start is taken back, so it is a refusal
    /// like the others and the name step comes back.
    #[test]
    fn a_create_whose_provider_cannot_start_reopens_the_name_step() {
        let mut app = test_app(default_bindings());
        // Passes the check that the command is installed, then fails to start:
        // its interpreter does not exist.
        let bin = tempfile::tempdir().expect("a folder");
        let broken = bin.path().join("broken-provider");
        std::fs::write(&broken, "#!/nonexistent/interpreter\n").expect("written");
        std::fs::set_permissions(&broken, std::os::unix::fs::PermissionsExt::from_mode(0o755))
            .expect("made executable");
        ask_provider_for_new_folder(&mut app, "talk-to-me");
        let chosen = planned_provider(&app);
        app.engine
            .config
            .providers
            .commands
            .get_mut(&chosen)
            .expect("the chosen provider is configured")
            .command = broken.to_string_lossy().to_string();
        press(&mut app, KeyCode::Enter);
        assert!(matches!(app.prompt, PromptState::None));

        hand_back_until(&mut app, |event| {
            matches!(event, dux_core::worker::WorkerEvent::AgentLaunchFailed(_))
        });
        app.drain_events();

        assert_name_step(&app, "talk-to-me");
        assert!(
            !dux_core::agent_folders::folder_path_for(
                &app.engine.standalone_agents_root(),
                "talk-to-me"
            )
            .exists(),
            "the folder the create made is taken back"
        );
    }

    /// The option shown as the default is the provider the agent runs, even when
    /// the global default changes while the question is open.
    #[test]
    fn the_default_shown_is_the_one_created_when_the_default_changes() {
        let mut app = test_app(default_bindings());
        let shown = app.engine.config.default_provider().as_str().to_string();
        ask_provider_for_new_folder(&mut app, "talk-to-me");
        let other = app
            .engine
            .config
            .providers
            .commands
            .keys()
            .find(|name| **name != shown)
            .expect("another configured provider")
            .clone();
        app.engine.config.defaults.provider = other;

        assert_eq!(planned_provider(&app), shown);
    }

    /// When the chosen custom provider is removed from config while the picker is
    /// open, planning the create refuses it rather than silently switching.
    #[test]
    fn a_provider_removed_while_asked_is_refused() {
        let mut app = test_app(default_bindings());
        app.engine.config.providers.commands.insert(
            "my-wrapper".to_string(),
            dux_core::config::ProviderCommandConfig {
                command: "sh".to_string(),
                ..Default::default()
            },
        );
        app.engine.config.defaults.provider = "my-wrapper".to_string();
        ask_provider_for_new_folder(&mut app, "talk-to-me");
        app.engine
            .config
            .providers
            .commands
            .shift_remove("my-wrapper");
        app.engine.config.defaults.provider = "claude".to_string();

        let refusal = app
            .planned_standalone_agent_create()
            .expect("a create is being planned")
            .expect_err("the create is refused");
        assert!(format!("{refusal:#}").contains("my-wrapper"), "{refusal:#}");
    }

    /// The project picker names the project it cannot use as a chip.
    #[test]
    fn picker_statuses_draw_the_project_as_a_chip() {
        let mut app = test_app(default_bindings());
        app.open_standalone_agent_browser();
        if let PromptState::BrowseProjects {
            project_chooser, ..
        } = &mut app.prompt
        {
            project_chooser.entries = vec![crate::app::ProjectChooserEntry {
                id: "project-1".to_string(),
                name: "demo".to_string(),
                path: "/tmp/demo".to_string(),
                shown_folder: "/tmp/demo".to_string(),
                agent_count: 0,
                path_missing: true,
                base_branch: None,
                orphaned: false,
                shortcut: Some(dux_core::standalone_shortcuts::ShortcutCheck::Failed),
            }];
            project_chooser.focused = true;
        }
        app.pick_standalone_chooser_entry();
        assert!(
            status_chip_names(&app, "picker refusal").contains(&"demo".to_string()),
            "{}",
            app.status.text()
        );
    }
    /// Picking a plain folder that is not a repository is accepted: the
    /// add-project validator would have refused it, and this flow must not
    /// consult it. Nothing is initialized in the folder either, and the pick
    /// itself creates nothing at all: it asks for a name first.
    #[test]
    fn picking_a_plain_folder_for_a_standalone_agent_is_accepted() {
        let mut app = test_app(default_bindings());
        let folder = tempfile::tempdir().expect("folder");
        let before: Vec<_> = std::fs::read_dir(folder.path())
            .unwrap()
            .filter_map(|e| e.ok().map(|e| e.file_name()))
            .collect();

        pick_standalone_folder(&mut app, folder.path());
        app.handle_key(KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE))
            .expect("the confirm key must be handled");

        assert_ne!(
            app.status.tone(),
            crate::statusline::StatusTone::Error,
            "a plain folder is the ordinary case: {}",
            app.status.text()
        );
        let after: Vec<_> = std::fs::read_dir(folder.path())
            .unwrap()
            .filter_map(|e| e.ok().map(|e| e.file_name()))
            .collect();
        assert_eq!(
            before, after,
            "picking a folder must not initialize anything in it"
        );
    }

    /// Picking the folder does not create anything: it asks for a name, the
    /// same single field the web dialog shows once a folder is chosen.
    #[test]
    fn picking_a_folder_for_a_standalone_agent_asks_for_a_name_first() {
        let mut app = test_app(default_bindings());
        let folder = tempfile::tempdir().expect("folder");

        pick_standalone_folder(&mut app, folder.path());

        match &app.prompt {
            PromptState::NameStandaloneAgent { folder: picked, .. } => {
                assert_eq!(
                    *picked,
                    crate::app::StandaloneFolder::Picked(
                        folder.path().to_string_lossy().to_string()
                    )
                );
            }
            other => panic!("expected the name prompt, got {other:?}"),
        }
        assert!(
            !app.engine.is_in_flight(&InFlightKey::CreateAgent),
            "picking the folder must not have created anything yet"
        );
    }

    /// Entering a project's folder from the picker names the project as a chip.
    #[test]
    fn entering_a_projects_folder_names_the_project_as_a_chip() {
        let mut app = test_app(default_bindings());
        app.open_standalone_agent_browser();
        if let PromptState::BrowseProjects {
            project_chooser, ..
        } = &mut app.prompt
        {
            project_chooser.entries = vec![crate::app::ProjectChooserEntry {
                id: "project-1".to_string(),
                name: "demo".to_string(),
                path: "/tmp/demo".to_string(),
                shown_folder: "/tmp/demo".to_string(),
                agent_count: 0,
                path_missing: false,
                base_branch: None,
                orphaned: false,
                shortcut: None,
            }];
            project_chooser.focused = true;
        }
        app.pick_standalone_chooser_entry();
        assert_eq!(
            crate::app::test_support::chips_of_status_saying(&app, "The folder browser is now in"),
            ["demo".to_string()]
        );
    }
}
