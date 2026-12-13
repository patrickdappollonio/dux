//! Terminal and startup-log text selection: the grid the drag maps onto, the
//! selection that follows its text, and the text a copy takes.

use super::components::wrap_lines::cluster_width;
use super::mouse_targets::{relative_point, relative_point_clamped};
use super::startup_log::{startup_log_row_glyphs, startup_log_selection_row};
use super::{
    App, CenterMode, FullscreenOverlay, OverlayMouseLayout, PromptState, SelectionOrigin,
    TermGridPos, TerminalSelection,
};
use crossterm::event::{MouseButton, MouseEvent, MouseEventKind};
use ratatui::buffer::CellWidth;
use ratatui::layout::Rect;

pub(super) fn snapshot_cell_columns(symbol: &str) -> u16 {
    let Some(first) = symbol.chars().next() else {
        return 1;
    };
    if first.is_control() {
        return 1;
    }
    let mut buf = [0u8; 4];
    first.encode_utf8(&mut buf).cell_width().max(1)
}

/// Assemble the copied text from cells already translated into the selection's
/// row frame and filtered to the highlight; gaps become spaces, blank rows empty lines.
fn assemble_selection_text(
    selected: &[(u16, u16, &str)],
    start_row: u16,
    start_col: u16,
    end_row: u16,
) -> String {
    if selected.is_empty() {
        return String::new();
    }
    let mut lines: Vec<String> = Vec::new();
    let mut current_row = start_row;
    let mut current_line = String::new();
    let mut expected_next_col: Option<u16> = None;

    for &(row, col, symbol) in selected {
        if row != current_row {
            lines.push(current_line.trim_end().to_string());
            for _ in (current_row + 1)..row {
                lines.push(String::new());
            }
            current_line = String::new();
            current_row = row;
            expected_next_col = None;
        }
        let expected_col = expected_next_col.unwrap_or(start_col.min(col));
        for _ in expected_col..col {
            current_line.push(' ');
        }
        current_line.push_str(symbol);
        expected_next_col = Some(col.saturating_add(snapshot_cell_columns(symbol)));
    }

    lines.push(current_line.trim_end().to_string());
    for _ in (current_row + 1)..=end_row {
        lines.push(String::new());
    }
    lines.join("\n")
}

impl App {
    /// Anchor a local text selection on the minimized agent grid, for a press the
    /// child will never see; the forward's own gates still apply.
    pub(super) fn begin_windowed_terminal_selection(&mut self, mouse: MouseEvent) {
        if !matches!(self.fullscreen_overlay, FullscreenOverlay::None)
            || !matches!(self.center_mode, CenterMode::Agent)
            || self.macro_bar.is_some()
            || self.resize_mode
            || self.selected_terminal_surface_client().is_none()
        {
            return;
        }
        self.handle_terminal_selection_mouse(mouse);
    }

    pub(super) fn terminal_selection_is_dragging(&self) -> bool {
        self.terminal_selection
            .as_ref()
            .is_some_and(|selection| selection.dragging)
    }

    /// End a live selection drag while keeping what it highlighted; a new press
    /// and a lost focus retire it, since the release may never arrive.
    pub(crate) fn end_terminal_selection_drag(&mut self) {
        if let Some(selection) = self.terminal_selection.as_mut() {
            selection.dragging = false;
        }
        if let Some(selection) = self.startup_log_selection.as_mut() {
            selection.dragging = false;
        }
    }

    /// Map screen coordinates to terminal grid position.
    /// Returns `None` if the point is outside the terminal area.
    fn screen_to_grid(&self, screen_col: u16, screen_row: u16) -> Option<TermGridPos> {
        let term_area = self.mouse_layout.focused_term?;
        let (col, row) = relative_point(term_area, screen_col, screen_row)?;
        Some(TermGridPos { row, col })
    }

    /// Map screen coordinates to the terminal grid, clamping to its edges so a
    /// drag that leaves the pane extends the selection to the nearest boundary.
    fn screen_to_grid_clamped(&self, screen_col: u16, screen_row: u16) -> Option<TermGridPos> {
        let term_area = self.mouse_layout.focused_term?;
        let (col, row) = relative_point_clamped(term_area, screen_col, screen_row);
        Some(TermGridPos { row, col })
    }

    pub(super) fn handle_terminal_selection_mouse(&mut self, mouse_ev: MouseEvent) {
        match mouse_ev.kind {
            MouseEventKind::Down(MouseButton::Left) => {
                if let Some(pos) = self.screen_to_grid(mouse_ev.column, mouse_ev.row) {
                    self.terminal_selection = Some(TerminalSelection {
                        anchor: pos,
                        end: pos,
                        dragging: true,
                        // Stamp the scroll state the last frame rendered from, not a
                        // fresh read: the click selects the cells on screen.
                        origin: self.snapshot_selection_origin(),
                        part: self.focused_part(),
                    });
                }
            }
            MouseEventKind::Drag(MouseButton::Left) => {
                let pos = self.screen_to_grid_clamped(mouse_ev.column, mouse_ev.row);
                // Read the live frame before taking the mutable borrow of the
                // selection.
                let now = self.snapshot_selection_origin();
                if let Some(sel) = &mut self.terminal_selection
                    && sel.dragging
                    && let Some(pos) = pos
                    // The clamped row is live while the anchor is in the press's frame,
                    // so translate it; `None` leaves the endpoint where it was.
                    && let Some(row) = sel.to_origin_row(pos.row, now)
                {
                    sel.end = TermGridPos { row, col: pos.col };
                }
            }
            MouseEventKind::Up(MouseButton::Left) => {
                if let Some(sel) = &mut self.terminal_selection
                    && sel.dragging
                {
                    sel.dragging = false;
                    if sel.anchor == sel.end {
                        // Single click, no actual selection.
                        self.terminal_selection = None;
                    } else {
                        self.copy_terminal_selection();
                    }
                }
            }
            _ => {}
        }
    }

    /// Extract text from the terminal snapshot within the active selection
    /// and copy it to the system clipboard.
    fn copy_terminal_selection(&mut self) {
        if matches!(self.fullscreen_overlay, FullscreenOverlay::StartupLog) {
            self.copy_startup_log_selection();
            return;
        }
        let text = self.terminal_selection_text();
        if !text.is_empty() {
            self.copy_to_clipboard(&text, "Terminal text copied to clipboard.");
        }
    }

    /// Build the text of the active terminal selection from the current grid, for
    /// a test to assert on without a clipboard worker in the loop.
    pub(crate) fn terminal_selection_text(&mut self) -> String {
        // Refresh the snapshot and retire a selection the grid can no longer
        // follow before cloning, since the copy must not run off a stale selection.
        self.refresh_snapshot_buf();
        self.drop_drifted_selection();
        let Some(sel) = self.terminal_selection.clone() else {
            return String::new();
        };
        let (start, end) = sel.ordered();

        // Read the grid's scroll state from the same snapshot the cells come from,
        // so the translation cannot be a frame out of step with them.
        let now = self.snapshot_selection_origin();

        // Rows are recorded in the frame the drag started in, so translate each live
        // cell back before testing it; otherwise the copy takes text that scrolled in.
        let selected: Vec<(u16, u16, &str)> = self
            .part_snapshots
            .get(self.focused_part())
            .buf
            .cells
            .iter()
            .filter_map(|cell| {
                let cell_row = sel.to_origin_row(cell.row, now)?;
                sel.contains(cell_row, cell.col)
                    .then(|| (cell_row, cell.col, cell.symbol.as_str()))
            })
            .collect();
        assemble_selection_text(&selected, start.row, start.col, end.row)
    }

    /// Where the startup log's body was drawn and how far it is scrolled, in
    /// wrapped rows: the promoted picker's body, or the fullscreen viewer's
    /// while it is up.
    fn startup_log_geometry(&self) -> Option<(Rect, u32)> {
        if let (
            PromptState::StartupCommandLogs(prompt),
            OverlayMouseLayout::StartupCommandLogs { body, .. },
        ) = (&self.prompt, self.overlay_layout.active)
        {
            return Some((body, prompt.scroll_offset));
        }
        if !matches!(self.fullscreen_overlay, FullscreenOverlay::StartupLog) {
            return None;
        }
        let body = self.mouse_layout.focused_term?;
        let viewer = self.startup_log_viewer.as_ref()?;
        Some((body, viewer.scroll_offset))
    }

    /// The wrapped log row and column under a screen point inside the body.
    fn screen_to_startup_log_row(&self, screen_col: u16, screen_row: u16) -> Option<(u32, u16)> {
        let (body, scroll_offset) = self.startup_log_geometry()?;
        let (col, row) = relative_point(body, screen_col, screen_row)?;
        Some((scroll_offset.saturating_add(u32::from(row)), col))
    }

    /// The selection point under a screen point, clamped into the body, counted
    /// from `startup_log_selection_base`.
    fn screen_to_startup_log_grid_clamped(
        &self,
        screen_col: u16,
        screen_row: u16,
    ) -> Option<TermGridPos> {
        let (body, scroll_offset) = self.startup_log_geometry()?;
        let (col, row) = relative_point_clamped(body, screen_col, screen_row);
        let log_row = scroll_offset
            .saturating_add(u32::from(row))
            .saturating_sub(self.startup_log_selection_base);
        Some(TermGridPos {
            row: u16::try_from(log_row).unwrap_or(u16::MAX),
            col,
        })
    }

    pub(super) fn handle_startup_log_selection_mouse(&mut self, mouse_ev: MouseEvent) -> bool {
        match mouse_ev.kind {
            MouseEventKind::Down(MouseButton::Left) => {
                if let Some((log_row, col)) =
                    self.screen_to_startup_log_row(mouse_ev.column, mouse_ev.row)
                {
                    // The anchor sits mid-range, so a drag can reach as far
                    // above it as below.
                    self.startup_log_selection_base =
                        log_row.saturating_sub(u32::from(u16::MAX / 2));
                    let pos = TermGridPos {
                        row: startup_log_selection_row(self.startup_log_selection_base, log_row)
                            .unwrap_or(u16::MAX),
                        col,
                    };
                    self.startup_log_selection = Some(TerminalSelection {
                        anchor: pos,
                        end: pos,
                        dragging: true,
                        // The log viewer's rows are absolute log lines, not viewport
                        // rows, so the selection needs no frame to translate against.
                        origin: SelectionOrigin::default(),
                        part: crate::app::CenterPart::Main,
                    });
                    return true;
                }
            }
            MouseEventKind::Drag(MouseButton::Left) => {
                let pos = self.screen_to_startup_log_grid_clamped(mouse_ev.column, mouse_ev.row);
                if let Some(sel) = &mut self.startup_log_selection
                    && sel.dragging
                    && let Some(pos) = pos
                {
                    sel.end = pos;
                    return true;
                }
            }
            MouseEventKind::Up(MouseButton::Left) => {
                if let Some(sel) = &mut self.startup_log_selection
                    && sel.dragging
                {
                    sel.dragging = false;
                    if sel.anchor == sel.end {
                        self.startup_log_selection = None;
                    } else {
                        self.copy_startup_log_selection();
                    }
                    return true;
                }
            }
            _ => {}
        }
        false
    }

    pub(super) fn copy_startup_log_selection(&mut self) {
        let Some(sel) = self.startup_log_selection.clone() else {
            return;
        };
        let Some(text) = self.startup_log_selection_text(&sel) else {
            return;
        };
        if !text.is_empty() {
            self.copy_to_clipboard(&text, "Startup command log text copied to clipboard.");
        }
    }

    /// The text `sel` covers, read from the rows the log's surface kept when
    /// they are at the width the selection was stamped at.
    fn startup_log_selection_text(&self, sel: &TerminalSelection) -> Option<String> {
        let (content, kept, wrap_width, width) = match (
            self.fullscreen_overlay,
            &self.startup_log_viewer,
            self.mouse_layout.focused_term,
            &self.prompt,
            self.overlay_layout.active,
        ) {
            (FullscreenOverlay::StartupLog, Some(viewer), Some(body), _, _) => (
                viewer.content.as_str(),
                viewer.wrapped.as_slice(),
                viewer.wrap_width,
                body.width,
            ),
            (
                _,
                _,
                _,
                PromptState::StartupCommandLogs(prompt),
                OverlayMouseLayout::StartupCommandLogs { body, .. },
            ) => (
                prompt.content.as_str(),
                prompt.wrapped.as_slice(),
                prompt.wrap_width,
                body.width,
            ),
            _ => return None,
        };
        let lines = crate::app::startup_log_rows(content, kept, wrap_width, width);
        let (start, end) = sel.ordered();
        let mut selected = Vec::new();
        let base = crate::numeric::u32_to_usize(self.startup_log_selection_base);
        for row in start.row..=end.row {
            let Some(line) = lines.get(base + usize::from(row)) else {
                continue;
            };
            let start_col = if row == start.row { start.col } else { 0 };
            let end_col = if row == end.row {
                end.col.saturating_add(1)
            } else {
                u16::MAX
            };
            // A glyph is selected when any column it covers is.
            let text = startup_log_row_glyphs(line)
                .into_iter()
                .filter(|(col, glyph)| {
                    let width = u16::try_from(cluster_width(glyph)).unwrap_or(1).max(1);
                    *col < end_col && col.saturating_add(width) > start_col
                })
                .map(|(_, glyph)| glyph)
                .collect::<String>();
            selected.push(text.trim_end().to_string());
        }
        Some(selected.join("\n"))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::app::test_support::*;
    use crate::app::{
        FocusPane, InputTarget, StartupCommandLogFocus, StartupCommandLogPrompt, TextInput,
    };
    use crate::clipboard::Clipboard;
    use crossterm::event::KeyModifiers;

    /// The minimized pane is a live terminal surface, so a drag over it selects
    /// text and the release copies it, exactly as the maximized pane does. The
    /// child here has no mouse tracking, so there is nobody else the gesture
    /// could belong to.
    #[test]
    fn windowed_drag_over_a_child_without_mouse_mode_selects_and_copies() {
        let mut app = test_app(default_bindings());
        install_feedable_pty(&mut app);
        install_mouse_layout(&mut app);
        app.selected_left = 1;
        app.center_mode = CenterMode::Agent;
        app.focus = FocusPane::Center;

        // focused_term is (21,1,55,16), so screen (21,1) is child cell (0,0),
        // where the fixture's READY sentinel starts.
        app.handle_mouse(mouse(MouseEventKind::Down(MouseButton::Left), 21, 1));
        assert!(
            app.terminal_selection
                .as_ref()
                .is_some_and(|selection| selection.dragging),
            "the press anchors a selection on the minimized grid"
        );

        app.handle_mouse(mouse(MouseEventKind::Drag(MouseButton::Left), 25, 1));
        app.handle_mouse(mouse(MouseEventKind::Up(MouseButton::Left), 25, 1));

        let selection = app
            .terminal_selection
            .clone()
            .expect("the release keeps the selection it made");
        assert!(!selection.dragging, "the release ends the drag");
        assert_eq!(selection.anchor, TermGridPos { row: 0, col: 0 });
        assert_eq!(selection.end, TermGridPos { row: 0, col: 4 });
        assert_eq!(
            app.terminal_selection_text(),
            "READY",
            "and the copy path has the dragged text to hand to the clipboard"
        );
    }

    /// A press that goes nowhere is still a plain click: anchor equals end, so
    /// the release retires the selection instead of copying an empty string,
    /// and the double click that maximizes the pane is untouched.
    #[test]
    fn a_windowed_click_that_never_moves_selects_nothing() {
        let mut app = test_app(default_bindings());
        install_feedable_pty(&mut app);
        install_mouse_layout(&mut app);
        app.selected_left = 1;
        app.center_mode = CenterMode::Agent;
        app.focus = FocusPane::Center;

        app.handle_mouse(mouse(MouseEventKind::Down(MouseButton::Left), 21, 1));
        app.handle_mouse(mouse(MouseEventKind::Up(MouseButton::Left), 21, 1));
        assert!(app.terminal_selection.is_none());

        app.handle_mouse(mouse(MouseEventKind::Down(MouseButton::Left), 21, 1));
        app.handle_mouse(mouse(MouseEventKind::Up(MouseButton::Left), 21, 1));
        assert_eq!(
            app.fullscreen_overlay,
            FullscreenOverlay::Agent,
            "the double click still maximizes"
        );
    }

    /// A selection drag retires on the events that mean its release will never
    /// come back, the same rule the sidebar row drag follows. Without it a
    /// press on the sidebar would be finished later by a drag over the grid.
    #[test]
    fn a_windowed_selection_drag_retires_on_focus_loss_and_on_the_next_press() {
        for retire in ["focus loss", "next press"] {
            let mut app = test_app(default_bindings());
            install_feedable_pty(&mut app);
            install_mouse_layout(&mut app);
            app.selected_left = 1;
            app.center_mode = CenterMode::Agent;
            app.focus = FocusPane::Center;

            app.handle_mouse(mouse(MouseEventKind::Down(MouseButton::Left), 21, 1));
            assert!(
                app.terminal_selection_is_dragging(),
                "test setup ({retire})"
            );

            if retire == "focus loss" {
                app.handle_terminal_event(crossterm::event::Event::FocusLost);
            } else {
                app.handle_mouse(mouse(MouseEventKind::Down(MouseButton::Left), 1, 1));
            }

            assert!(
                !app.terminal_selection_is_dragging(),
                "the gesture is over ({retire})"
            );
            app.handle_mouse(mouse(MouseEventKind::Drag(MouseButton::Left), 25, 1));
            assert_eq!(
                app.terminal_selection
                    .as_ref()
                    .map(|selection| selection.end),
                Some(TermGridPos { row: 0, col: 0 }),
                "so a later drag extends nothing ({retire})"
            );
        }
    }

    /// Shift is dux's selection modifier on the maximized pane; the minimized
    /// pane answers a shift drag the same way, so a mouse-tracking child does
    /// not get to keep the one gesture that reads its output.
    #[test]
    fn windowed_shift_drag_selects_locally_over_a_mouse_mode_child() {
        let mut app = test_app(default_bindings());
        install_mouse_forward_child(&mut app, "\\033[?1002h");
        app.focus = FocusPane::Center;

        // A real gesture always follows a frame; the press stamps the grid the
        // last frame was read from, and an unstamped one reads as drifted.
        app.refresh_snapshot_buf();

        let shift = |kind, column, row| MouseEvent {
            kind,
            column,
            row,
            modifiers: KeyModifiers::SHIFT,
        };
        app.handle_mouse(shift(MouseEventKind::Down(MouseButton::Left), 25, 3));
        app.handle_mouse(shift(MouseEventKind::Drag(MouseButton::Left), 30, 3));
        app.handle_mouse(shift(MouseEventKind::Up(MouseButton::Left), 30, 3));

        let selection = app
            .terminal_selection
            .clone()
            .expect("a shift drag selects locally");
        assert!(!selection.dragging);
        assert_eq!(selection.anchor, TermGridPos { row: 2, col: 4 });
        assert_eq!(selection.end, TermGridPos { row: 2, col: 9 });
        assert_eq!(
            app.center_mouse_forward, None,
            "and nothing was forwarded to the child"
        );
        std::thread::sleep(std::time::Duration::from_millis(300));
        let rendered = forwarded_echo(&app);
        assert!(
            !rendered.contains("[<"),
            "a shift drag is dux's selection, not the child's; got {rendered:?}"
        );
    }

    #[test]
    fn a_cells_column_count_comes_from_its_base_character() {
        // The snapshot folds combining marks into the cell they modify and drops
        // the spacer that follows a wide glyph, so the base character alone
        // decides how many columns the cell spans.
        assert_eq!(snapshot_cell_columns("a"), 1);
        assert_eq!(snapshot_cell_columns("日"), 2);
        assert_eq!(snapshot_cell_columns("e\u{301}"), 1);
        assert_eq!(
            snapshot_cell_columns("\u{301}"),
            1,
            "a bare mark still owns a cell"
        );
        assert_eq!(snapshot_cell_columns(""), 1);
    }

    #[test]
    fn copied_wide_glyphs_carry_no_invented_spaces() {
        // The wide glyph's spacer cell is absent from the snapshot, so the run is
        // at columns 0, 2, 4. Counting chars read that as a gap and padded it.
        let cells = [(0u16, 0u16, "日"), (0, 2, "本"), (0, 4, "語")];
        assert_eq!(assemble_selection_text(&cells, 0, 0, 0), "日本語");
    }

    #[test]
    fn copied_combining_marks_do_not_eat_the_next_column() {
        // "e" plus a combining acute is ONE cell, so the next cell is at column 1
        // and nothing is padded. Measuring by chars made the cell look two wide
        // and swallowed the following character's column.
        let cells = [(0u16, 0u16, "e\u{301}"), (0, 1, "x")];
        assert_eq!(assemble_selection_text(&cells, 0, 0, 0), "e\u{301}x");
    }

    #[test]
    fn a_genuine_column_gap_is_still_padded() {
        // Nothing about the wide-glyph fix may lose a real hole: a run that skips
        // columns keeps its spacing, and a run indented past the selection start
        // keeps that indent.
        let cells = [(0u16, 0u16, "a"), (0, 4, "b")];
        assert_eq!(assemble_selection_text(&cells, 0, 0, 0), "a   b");

        let indented = [(0u16, 3u16, "a")];
        assert_eq!(assemble_selection_text(&indented, 0, 0, 0), "   a");

        // A wide glyph followed by a real hole pads from the column AFTER the
        // glyph's two cells, not from the column after its one char.
        let mixed = [(0u16, 0u16, "日"), (0, 5, "z")];
        assert_eq!(assemble_selection_text(&mixed, 0, 0, 0), "日   z");
    }

    #[test]
    fn a_multi_row_selection_keeps_its_blank_rows() {
        let cells = [(1u16, 0u16, "a"), (3, 0, "b")];
        assert_eq!(assemble_selection_text(&cells, 0, 0, 4), "\na\n\nb\n");
        assert_eq!(assemble_selection_text(&[], 0, 0, 4), "");
    }

    /// Output arriving after the drag must not change what the copy yields.
    /// This is the live-edge race: the rows slide up under the recorded
    /// coordinates, so without translating them the copy takes whatever text
    /// landed on those screen rows instead.
    #[test]
    fn copy_follows_its_text_when_output_arrives() {
        let mut app = test_app(default_bindings());
        fill_and_select_l30(&mut app);

        feed_until_history(&mut app, "M00\nM01\nM02\n", 21);

        assert_eq!(
            app.terminal_selection_text(),
            "L30",
            "the copy must yield the highlighted text, not the text that \
             scrolled into its screen rows"
        );
    }

    /// Scrolling back must move the highlight WITH its text. The selection is
    /// no longer cleared on a local scroll, so the render predicate has to
    /// answer for the row the text moved to and stop answering for the row it
    /// left.
    #[test]
    fn highlight_follows_its_text_when_the_view_scrolls() {
        let mut app = test_app(default_bindings());
        let row = fill_and_select_l30(&mut app);

        app.selected_terminal_surface_client()
            .expect("provider")
            .scroll(dux_core::pty::ScrollDirection::Up, 5);
        app.refresh_snapshot_buf();
        let now = app.snapshot_selection_origin();
        let sel = app.terminal_selection.clone().expect("selection survives");

        assert_eq!(
            snapshot_row_of(&mut app, "L30"),
            row + 5,
            "scrolling back 5 lines must carry the text 5 rows down the screen"
        );
        assert!(
            sel.contains_live(row + 5, 0, now),
            "the highlight must cover the row the text moved to"
        );
        assert!(
            !sel.contains_live(row, 0, now),
            "the highlight must leave the row the text vacated"
        );
        assert_eq!(
            app.terminal_selection_text(),
            "L30",
            "and the copy must still yield that text"
        );
    }

    /// Once the scrollback ring is FULL, `to_origin_row`'s correction stops
    /// working. It uses history GROWTH to stand in for the grid's advancing
    /// bottom, and that equivalence holds only while history is growing: at
    /// capacity the ring stops growing while the bottom keeps moving, so the
    /// correction under-counts by exactly the number of lines produced.
    ///
    /// This is not an edge case. With the default 10,000-line scrollback,
    /// saturation is the STEADY STATE of any long session, so silently pointing
    /// the highlight and the copy at different text would be the normal
    /// behaviour rather than a corner. Measured on this 5-line ring before the
    /// fix: select L30, feed three lines, and the copy yields "L33". A
    /// selection that vanishes is honest; one that quietly names other text is
    /// not, so the selection is dropped instead.
    #[test]
    fn a_saturated_scrollback_drops_the_selection_rather_than_naming_other_text() {
        let mut app = app_with_saturated_scrollback();

        feed_until_row_present(&mut app, "M00\nM01\nM02\n", "M02");
        app.refresh_snapshot_buf();
        app.drop_drifted_selection();

        assert!(
            app.terminal_selection.is_none(),
            "the selection must be dropped, not silently re-pointed; it still \
             named {:?}",
            app.terminal_selection_text()
        );
    }

    /// The guard is keyed on SATURATION, not on "output arrived". Below
    /// capacity the correction is exact, and a selection that follows its text
    /// through arriving output is the behaviour the translation exists for.
    #[test]
    fn an_unsaturated_scrollback_still_follows_its_text_through_output() {
        let mut app = test_app(default_bindings());
        fill_and_select_l30(&mut app);

        feed_until_history(&mut app, "M00\nM01\nM02\n", 21);
        app.refresh_snapshot_buf();
        app.drop_drifted_selection();

        assert_eq!(
            app.terminal_selection_text(),
            "L30",
            "a selection below capacity must survive and keep naming its text"
        );
    }

    /// The drag endpoint is written while the button is still DOWN, so output
    /// that arrives mid-drag slides the grid under it. `anchor` and `origin`
    /// are stamped in the frame the mouse went down in, and the endpoint has to
    /// be recorded in that same frame or the selection's EXTENT is wrong by the
    /// drift, in the highlight and in the copy alike.
    ///
    /// Translation was implemented at both READ sites and omitted at the one
    /// WRITE site. Nothing caught it because every other selection fixture in
    /// this file builds its selection with the drag already finished, so the
    /// endpoint is never written against a frame that has since moved.
    #[test]
    fn a_drag_that_races_output_selects_the_rows_the_user_dragged_over() {
        let mut app = test_app(default_bindings());
        install_mouse_layout(&mut app);
        let term = app.mouse_layout.focused_term.expect("agent term rect");
        fill_and_select_l30(&mut app);
        // Start from no selection: this test builds one with the mouse.
        app.terminal_selection = None;

        // Button down on L30, in the frame the user is looking at.
        let anchor_row = snapshot_row_of(&mut app, "L30");
        app.handle_terminal_selection_mouse(mouse(
            MouseEventKind::Down(MouseButton::Left),
            term.x,
            term.y + anchor_row,
        ));

        // Three lines arrive while the button is still held. The grid slides up
        // by three; the user's finger has not moved.
        feed_until_history(&mut app, "M00\nM01\nM02\n", 21);

        // Now they drag down to L32, wherever it has ended up on screen.
        let end_row = snapshot_row_of(&mut app, "L32");
        assert_eq!(
            end_row,
            anchor_row - 1,
            "test premise: the output moved the text under the drag (L32 is now \
             ABOVE where L30 was), so an untranslated endpoint cannot be right \
             by accident"
        );
        app.handle_terminal_selection_mouse(mouse(
            MouseEventKind::Drag(MouseButton::Left),
            term.x + 2,
            term.y + end_row,
        ));

        assert_eq!(
            app.terminal_selection_text(),
            "L30\nL31\nL32",
            "the selection must cover the text the user dragged over"
        );
    }

    /// A wheel that scrolls dux's OWN scrollback keeps the selection: the text
    /// is still on screen and `to_origin_row` follows it there. This is the
    /// behaviour the old unconditional clear made impossible, which is what
    /// made "scroll back, then select" the only reliable way to copy.
    #[test]
    fn local_wheel_scroll_keeps_the_selection() {
        let mut app = test_app(default_bindings());
        install_mouse_layout(&mut app);
        fill_and_select_l30(&mut app);
        set_forward_scroll(&mut app, ForwardScroll::Never);
        app.input_target = InputTarget::Agent;

        app.process_raw_input_bytes(WHEEL_UP_IN_PANE);

        assert!(
            app.terminal_selection.is_some(),
            "a local scroll must not drop the selection"
        );
        assert_eq!(
            app.terminal_selection_text(),
            "L30",
            "and it must still name the same text"
        );
    }

    /// The paired half of the width rule: a HEIGHT-only change is not a
    /// reflow. Alacritty moves whole lines between history and the viewport
    /// without rewrapping them, the offset/total arithmetic translates that
    /// exactly, and the selection keeps naming its text. Retiring on any
    /// dimension change threw away a selection every time the user resized the
    /// terminal vertically, which the arithmetic never needed.
    #[test]
    fn a_selection_survives_a_rows_only_resize_and_keeps_naming_its_text() {
        let mut app = test_app(default_bindings());
        fill_and_select_l30(&mut app);
        let stamped = app
            .terminal_selection
            .as_ref()
            .expect("selection")
            .origin
            .grid_size;

        app.selected_terminal_surface_client()
            .expect("provider")
            .resize(stamped.0 - 4, stamped.1)
            .expect("resize");
        app.refresh_snapshot_buf();
        app.drop_drifted_selection();

        assert_eq!(
            app.terminal_selection_text(),
            "L30",
            "a rows-only resize must keep the selection on the text it named"
        );
    }

    /// A wheel that is FORWARDED to the child does drop it. The child repaints
    /// the grid however it likes, and nothing in the snapshot's scroll numbers
    /// describes that, so there is no text left to follow.
    #[test]
    fn forwarded_wheel_scroll_drops_the_selection() {
        let mut app = test_app(default_bindings());
        install_mouse_layout(&mut app);
        fill_and_select_l30(&mut app);
        set_forward_scroll(&mut app, ForwardScroll::Always);
        app.input_target = InputTarget::Agent;

        app.process_raw_input_bytes(WHEEL_UP_IN_PANE);

        assert!(
            app.terminal_selection.is_none(),
            "a forwarded scroll must drop the selection"
        );
    }

    /// The RENDERER half of the same guarantee. The test above pins the
    /// predicate; this one draws a real frame and reads the styles back, so the
    /// agent pane cannot quietly go back to testing raw screen rows.
    #[test]
    fn rendered_highlight_follows_its_text_when_the_view_scrolls() {
        let mut app = test_app(default_bindings());
        app.center_mode = CenterMode::Agent;
        fill_and_select_l30(&mut app);

        let mut terminal = test_terminal();
        // The first frame resizes the PTY from its spawn geometry to the pane's,
        // and a selection stamped against a geometry that was never drawn is
        // retired by design (see `SelectionOrigin::grid_size`). A real drag
        // happens on a drawn grid, so settle the geometry and stamp there.
        draw_frame(&mut app, &mut terminal);
        let row = snapshot_row_of(&mut app, "L30");
        select_row(&mut app, row, 2);

        draw_frame(&mut app, &mut terminal);
        let before = highlighted_rows(&terminal);
        assert_eq!(
            before.len(),
            1,
            "the fixture must draw exactly one highlighted row or this test \
             proves nothing"
        );
        // Naming the TEXT, not just the row.
        assert_eq!(
            highlighted_text(&terminal, before[0]),
            "L30",
            "the highlight must sit on the text that was selected"
        );

        app.selected_terminal_surface_client()
            .expect("provider")
            .scroll(dux_core::pty::ScrollDirection::Up, 5);
        draw_frame(&mut app, &mut terminal);
        let after = highlighted_rows(&terminal);

        assert_eq!(
            highlighted_text(&terminal, after.first().copied().unwrap_or(0)),
            "L30",
            "and must still sit on it after the scroll"
        );
        assert_eq!(
            after,
            before.iter().map(|r| r + 5).collect::<Vec<_>>(),
            "scrolling back 5 lines must carry the painted highlight 5 screen \
             rows down with its text, not leave it where it was (selection \
             recorded at PTY row {row})"
        );
    }

    /// Copying a selection copies the rows the frame kept for the log when they
    /// are at the selection's width, and that is the text a fresh wrap gives.
    #[test]
    fn copying_a_startup_log_selection_uses_the_rows_kept_for_it() {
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

        let mut app = test_app(default_bindings());
        app.clipboard = Clipboard::from_fn(record);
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
        let viewer = app.startup_log_viewer.as_ref().expect("viewer");
        assert_eq!(
            viewer.wrapped,
            vec!["first line".to_string(), "second line".to_string()],
            "test premise: the frame kept the log's own rows"
        );

        // A selection over the first row, so the copied text is that row.
        let selection = TerminalSelection {
            anchor: TermGridPos { row: 0, col: 0 },
            end: TermGridPos {
                row: 0,
                col: body.width.saturating_sub(1),
            },
            dragging: false,
            origin: SelectionOrigin::default(),
            part: crate::app::CenterPart::Main,
        };
        app.startup_log_selection = Some(selection.clone());
        app.copy_startup_log_selection();
        drain_until(
            &mut app,
            "startup command log clipboard copy status",
            |app| app.status.text() == "Startup command log text copied to clipboard.",
        );
        assert_eq!(
            COPIED.lock().expect("the test's clipboard lock").as_str(),
            "first line",
            "the kept rows say the same text a fresh wrap would"
        );

        // Rows kept at the same width are the ones the copy reads: a fresh wrap
        // of the log would name the first line instead.
        app.startup_log_viewer.as_mut().expect("viewer").wrapped =
            vec!["kept first".to_string(), "kept second".to_string()];
        app.startup_log_selection = Some(selection);
        app.copy_startup_log_selection();
        drain_until(
            &mut app,
            "startup command log clipboard copy status",
            |app| app.status.text() == "Startup command log text copied to clipboard.",
        );
        assert_eq!(
            COPIED.lock().expect("the test's clipboard lock").as_str(),
            "kept first",
            "the copy read the rows kept at the selection's width"
        );

        // With no rows kept, the copy wraps the log as it always has.
        app.startup_log_viewer.as_mut().expect("viewer").wrapped = Vec::new();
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
            "first line",
            "a copy with nothing kept still wraps the log itself"
        );
    }

    /// Copying a selection in the picker's output copies the rows the frame
    /// kept for it when they are at the body's width.
    #[test]
    fn copying_a_startup_log_picker_selection_uses_the_rows_kept_for_it() {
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

        let mut app = test_app(default_bindings());
        app.clipboard = Clipboard::from_fn(record);
        app.prompt = PromptState::StartupCommandLogs(StartupCommandLogPrompt {
            return_to: None,
            scope_label: dux_core::prose::Prose::new()
                .text("project ")
                .quoted("demo"),
            entries: Vec::new(),
            selected: 0,
            filter: TextInput::new(),
            searching: false,
            content: "first line\nsecond line".to_string(),
            scroll_offset: 0,
            wrap_width: 0,
            wrapped: Vec::new(),
            focus: StartupCommandLogFocus::List,
        });
        let mut terminal = Terminal::new(TestBackend::new(120, 40)).expect("terminal");
        terminal
            .draw(|frame| app.render(frame))
            .expect("render frame");
        let OverlayMouseLayout::StartupCommandLogs { body, .. } = app.overlay_layout.active else {
            panic!("expected the startup command logs layout");
        };
        let PromptState::StartupCommandLogs(prompt) = &mut app.prompt else {
            panic!("expected the startup-log picker");
        };
        assert_eq!(
            prompt.wrap_width, body.width,
            "test premise: the frame kept rows at the body's width"
        );
        prompt.wrapped = vec!["kept first".to_string(), "kept second".to_string()];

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
            "kept first",
            "the picker's copy read the rows kept at the body's width"
        );
    }
    /// A drag in the fullscreen startup log that is scrolled down highlights
    /// and copies the lines under the pointer, not the log's first lines.
    #[test]
    fn startup_log_fullscreen_drag_while_scrolled_copies_the_drawn_lines() {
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

        let mut app = test_app(default_bindings());
        app.clipboard = Clipboard::from_fn(record);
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
            scroll_offset: 10,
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
            body.x + body.width.saturating_sub(1),
            body.y + 2,
        ));
        // Highlighted on screen, not only copied: the drag covers line 10 to
        // line 12, so those drawn rows wear the selection background and the
        // rows below them do not.
        let highlighted = render_at(&mut app, 120, 24);
        for row in 0..usize::from(body.height) {
            let line = 10 + row;
            let y = body.y + u16::try_from(row).expect("a drawn row fits");
            assert_eq!(
                highlighted[(body.x, y)].bg == app.theme.selection_bg,
                (10..=12).contains(&line),
                "row {y} draws line {line}, highlighted only inside the drag"
            );
        }
        app.handle_mouse(mouse(
            MouseEventKind::Up(MouseButton::Left),
            body.x + body.width.saturating_sub(1),
            body.y + 2,
        ));
        drain_until(
            &mut app,
            "startup command log clipboard copy status",
            |app| app.status.text() == "Startup command log text copied to clipboard.",
        );

        assert_eq!(
            COPIED.lock().expect("the test's clipboard lock").as_str(),
            "line 10\nline 11\nline 12",
            "the copy is the lines drawn under the drag"
        );
    }

    /// Drag over the first three rows drawn in `body`, checking that exactly
    /// those rows are highlighted, then release, which copies them.
    fn drag_over_the_first_three_drawn_rows(app: &mut App, body: Rect) {
        app.handle_mouse(mouse(
            MouseEventKind::Down(MouseButton::Left),
            body.x,
            body.y,
        ));
        app.handle_mouse(mouse(
            MouseEventKind::Drag(MouseButton::Left),
            body.x + body.width.saturating_sub(1),
            body.y + 2,
        ));
        let highlighted = render_at(app, 120, 40);
        for row in 0..body.height {
            assert_eq!(
                highlighted[(body.x, body.y + row)].bg == app.theme.selection_bg,
                row <= 2,
                "drawn row {row} is highlighted only inside the drag"
            );
        }
        app.handle_mouse(mouse(
            MouseEventKind::Up(MouseButton::Left),
            body.x + body.width.saturating_sub(1),
            body.y + 2,
        ));
        drain_until(app, "startup command log clipboard copy status", |app| {
            app.status.text() == "Startup command log text copied to clipboard."
        });
    }

    /// In the fullscreen startup log scrolled past its 65,535th row, a drag
    /// highlights and copies the lines drawn under it.
    #[test]
    fn a_drag_in_the_fullscreen_log_past_the_u16_rows_selects_the_drawn_lines() {
        static COPIED: std::sync::Mutex<String> = std::sync::Mutex::new(String::new());
        fn record(text: &str) -> anyhow::Result<()> {
            let mut copied = COPIED
                .lock()
                .map_err(|_| anyhow::anyhow!("the test's clipboard lock is poisoned"))?;
            *copied = text.to_string();
            Ok(())
        }

        let mut app = test_app(default_bindings());
        app.clipboard = Clipboard::from_fn(record);
        app.startup_log_viewer = Some(crate::app::StartupLogViewer {
            scope_label: dux_core::prose::Prose::new()
                .text("project ")
                .quoted("demo"),
            path: None,
            display_name: "startup.log".to_string(),
            content: long_startup_log("log line"),
            scroll_offset: PAST_THE_U16_ROWS.1,
            wrap_width: 0,
            wrapped: Vec::new(),
            search: TextInput::new(),
            searching: false,
            return_to: None,
        });
        app.fullscreen_overlay = FullscreenOverlay::StartupLog;
        render_at(&mut app, 120, 40);
        let body = app.mouse_layout.focused_term.expect("log body");

        drag_over_the_first_three_drawn_rows(&mut app, body);

        assert_eq!(
            COPIED.lock().expect("the test's clipboard lock").as_str(),
            "log line 69000\nlog line 69001\nlog line 69002",
            "the copy is the lines drawn under the drag"
        );
    }

    /// The same drag in the startup-log dialog's output body.
    #[test]
    fn a_drag_in_the_log_dialog_past_the_u16_rows_selects_the_drawn_lines() {
        static COPIED: std::sync::Mutex<String> = std::sync::Mutex::new(String::new());
        fn record(text: &str) -> anyhow::Result<()> {
            let mut copied = COPIED
                .lock()
                .map_err(|_| anyhow::anyhow!("the test's clipboard lock is poisoned"))?;
            *copied = text.to_string();
            Ok(())
        }

        let mut app = test_app(default_bindings());
        app.clipboard = Clipboard::from_fn(record);
        app.prompt = PromptState::StartupCommandLogs(StartupCommandLogPrompt {
            return_to: None,
            scope_label: dux_core::prose::Prose::new()
                .text("project ")
                .quoted("demo"),
            entries: Vec::new(),
            selected: 0,
            filter: TextInput::new(),
            searching: false,
            content: long_startup_log("output line"),
            scroll_offset: PAST_THE_U16_ROWS.1,
            wrap_width: 0,
            wrapped: Vec::new(),
            focus: StartupCommandLogFocus::List,
        });
        render_at(&mut app, 120, 40);
        let OverlayMouseLayout::StartupCommandLogs { body, .. } = app.overlay_layout.active else {
            panic!("expected the startup command logs layout");
        };

        drag_over_the_first_three_drawn_rows(&mut app, body);

        assert_eq!(
            COPIED.lock().expect("the test's clipboard lock").as_str(),
            "output line 69000\noutput line 69001\noutput line 69002",
            "the copy is the lines drawn under the drag"
        );
    }
}
