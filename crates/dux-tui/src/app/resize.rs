//! Dragging a pane divider, the resize keys, and the pane widths the config
//! carries between runs.

use super::{App, DockLayout, DraggedDivider, FocusPane};
use crate::keybindings::{Action, BindingScope};
use crate::numeric::u32_to_u16_wrapping;
use crossterm::event::KeyEvent;

const MIN_LEFT_WIDTH_PCT: u16 = 14;

const MAX_LEFT_WIDTH_PCT: u16 = 38;

const MIN_RIGHT_WIDTH_PCT: u16 = 14;

const MAX_RIGHT_WIDTH_PCT: u16 = 50;

const MIN_CENTER_WIDTH_PCT: u16 = 20;

fn clamp_left_width_pct(left_width_pct: u16, right_width_pct: u16) -> u16 {
    let max_left = MAX_LEFT_WIDTH_PCT.min(
        100u16
            .saturating_sub(MIN_CENTER_WIDTH_PCT)
            .saturating_sub(right_width_pct),
    );
    left_width_pct.clamp(MIN_LEFT_WIDTH_PCT, max_left.max(MIN_LEFT_WIDTH_PCT))
}

fn clamp_right_width_pct(right_width_pct: u16, left_width_pct: u16) -> u16 {
    let max_right = MAX_RIGHT_WIDTH_PCT.min(
        100u16
            .saturating_sub(MIN_CENTER_WIDTH_PCT)
            .saturating_sub(left_width_pct),
    );
    right_width_pct.clamp(MIN_RIGHT_WIDTH_PCT, max_right.max(MIN_RIGHT_WIDTH_PCT))
}

fn pct_from_columns(columns: u16, total_width: u16) -> u16 {
    if total_width == 0 {
        return 0;
    }

    u32_to_u16_wrapping(
        ((u32::from(columns) * 100) + (u32::from(total_width) / 2)) / u32::from(total_width),
    )
}

impl App {
    pub(super) fn handle_resize_key(&mut self, key: KeyEvent) {
        if let Some(action) = self.bindings.lookup(&key, BindingScope::Resize) {
            if self.focus == FocusPane::Files {
                match action {
                    Action::ResizeShrink => {
                        self.set_right_width_pct(self.right_width_pct.saturating_add(2));
                    }
                    Action::ResizeGrow => {
                        self.set_right_width_pct(self.right_width_pct.saturating_sub(2));
                    }
                    _ => {}
                }
            } else {
                match action {
                    Action::ResizeShrink => {
                        self.set_left_width_pct(self.left_width_pct.saturating_sub(2));
                    }
                    Action::ResizeGrow => {
                        self.set_left_width_pct(self.left_width_pct.saturating_add(2));
                    }
                    _ => {}
                }
            }
        }
    }

    fn set_left_width_pct(&mut self, left_width_pct: u16) {
        self.left_width_pct = clamp_left_width_pct(left_width_pct, self.right_width_pct);
        self.right_width_pct = clamp_right_width_pct(self.right_width_pct, self.left_width_pct);
    }

    fn set_right_width_pct(&mut self, right_width_pct: u16) {
        self.right_width_pct = clamp_right_width_pct(right_width_pct, self.left_width_pct);
        self.left_width_pct = clamp_left_width_pct(self.left_width_pct, self.right_width_pct);
    }

    pub(super) fn update_dragged_panes(&mut self, column: u16, row: u16) {
        let body = self.mouse_layout.body;
        if body.width == 0 {
            return;
        }

        let body_right = body.x + body.width;
        match self.mouse_drag {
            Some(DraggedDivider::Left) => {
                let columns = column
                    .saturating_sub(body.x)
                    .saturating_add(1)
                    .clamp(1, body.width);
                self.set_left_width_pct(pct_from_columns(columns, body.width));
            }
            Some(DraggedDivider::Right) => {
                let columns = body_right.saturating_sub(column).clamp(1, body.width);
                self.set_right_width_pct(pct_from_columns(columns, body.width));
            }
            Some(DraggedDivider::Dock) => self.drag_dock_divider(row),
            Some(DraggedDivider::Staged) => {
                let right = self.mouse_layout.right;
                if right.height > 0 {
                    let right_bottom = right.y + right.height;
                    let staged_rows = right_bottom.saturating_sub(row).clamp(1, right.height);
                    let pct = pct_from_columns(staged_rows, right.height);
                    self.staged_pane_height_pct =
                        dux_core::config_effective::effective_pane_height_pct(pct);
                }
            }
            Some(DraggedDivider::Commit) => {
                // The commit divider resizes the split between Staged Changes and
                // Commit Message; the right pane bottom keeps it stable while rects are stale.
                if let Some(staged) = self.mouse_layout.staged_list {
                    let right = self.mouse_layout.right;
                    let sub_top = staged.y.saturating_sub(1); // include staged border
                    let sub_bottom = right.y + right.height;
                    let sub_height = sub_bottom.saturating_sub(sub_top);
                    if sub_height > 0 {
                        let commit_rows = sub_bottom.saturating_sub(row).clamp(1, sub_height);
                        let pct = pct_from_columns(commit_rows, sub_height);
                        self.commit_pane_height_pct =
                            dux_core::config_effective::effective_pane_height_pct(pct);
                    }
                }
            }
            None => {}
        }
    }

    /// Move the divider between an agent and its dock to `row`; dragged to either
    /// edge of the center pane it shows one part alone.
    fn drag_dock_divider(&mut self, row: u16) {
        let Some(stack) = self.mouse_layout.center_stack else {
            return;
        };
        if stack.height < 2 {
            return;
        }
        let Some(session_id) = self.selected_session().map(|s| s.id.clone()) else {
            return;
        };
        if self.refuse_row_change_of(&session_id) {
            self.abandon_dock_divider_drag();
            return;
        }
        let edge = if row <= stack.y {
            Some(DockLayout::Term)
        } else if row >= stack.bottom().saturating_sub(1) {
            Some(DockLayout::Agent)
        } else {
            None
        };
        if let Some(layout) = edge {
            self.set_dock_layout(&session_id, layout);
            return;
        }
        let dock_rows = stack.bottom().saturating_sub(row);
        self.terminal_dock_pct = dux_core::config_effective::effective_pane_height_pct(
            pct_from_columns(dock_rows, stack.height),
        );
    }

    pub(super) fn persist_pane_widths(&mut self) {
        if self.engine.config.ui.left_width_pct != self.left_width_pct
            || self.engine.config.ui.right_width_pct != self.right_width_pct
            || self.engine.config.ui.terminal_dock_pct != self.terminal_dock_pct
            || self.engine.config.ui.staged_pane_height_pct != self.staged_pane_height_pct
            || self.engine.config.ui.commit_pane_height_pct != self.commit_pane_height_pct
        {
            self.engine.config.ui.left_width_pct = self.left_width_pct;
            self.engine.config.ui.right_width_pct = self.right_width_pct;
            self.engine.config.ui.terminal_dock_pct = self.terminal_dock_pct;
            self.engine.config.ui.staged_pane_height_pct = self.staged_pane_height_pct;
            self.engine.config.ui.commit_pane_height_pct = self.commit_pane_height_pct;
            self.engine
                .config_writer
                .save_lazy(self.engine.config.clone());
        }
    }
}

#[cfg(test)]
mod tests {
    use crate::app::test_support::*;
    use crossterm::event::{MouseButton, MouseEventKind};
    use ratatui::layout::Rect;

    #[test]
    fn mouse_drag_left_divider_updates_widths() {
        let mut app = test_app(default_bindings());
        install_mouse_layout(&mut app);

        app.handle_mouse(mouse(MouseEventKind::Down(MouseButton::Left), 19, 5));
        app.handle_mouse(mouse(MouseEventKind::Drag(MouseButton::Left), 30, 5));

        assert!(app.left_width_pct > 20);
        assert!(app.left_width_pct + app.right_width_pct <= 80);
    }

    #[test]
    fn mouse_journey_divider_drag_persists_widths_on_release() {
        let mut app = test_app(default_bindings());
        install_mouse_layout(&mut app);
        let original_left = app.engine.config.ui.left_width_pct;
        let original_right = app.engine.config.ui.right_width_pct;

        app.handle_mouse(mouse(MouseEventKind::Down(MouseButton::Left), 19, 5));
        app.handle_mouse(mouse(MouseEventKind::Drag(MouseButton::Left), 30, 5));
        app.handle_mouse(mouse(MouseEventKind::Up(MouseButton::Left), 30, 5));

        assert_ne!(app.left_width_pct, original_left);
        assert_eq!(app.engine.config.ui.left_width_pct, app.left_width_pct);
        assert_eq!(app.engine.config.ui.right_width_pct, app.right_width_pct);
        assert_eq!(app.engine.config.ui.right_width_pct, original_right);
    }

    #[test]
    fn mouse_drag_staged_divider_updates_height() {
        let mut app = test_app(default_bindings());
        install_mouse_layout(&mut app);
        // Set up a layout with a gap between unstaged and staged content areas
        // to represent the border row where the divider lives.
        // unstaged inner content: rows 1..7 (y=1, height=6)
        // border gap: row 7
        // staged inner content: rows 8..12 (y=8, height=5)
        app.mouse_layout.unstaged_list = Some(Rect::new(78, 1, 21, 6));
        app.mouse_layout.staged_list = Some(Rect::new(78, 8, 21, 5));
        app.engine.unstaged_files = vec![changed_file("a.txt", "M", 1, 0)];
        app.engine.staged_files = vec![changed_file("b.txt", "A", 1, 0)];
        let original = app.staged_pane_height_pct;

        // Click on the gap row (7), which is inside the divider zone.
        app.handle_mouse(mouse(MouseEventKind::Down(MouseButton::Left), 80, 7));
        assert!(app.mouse_drag.is_some());

        // Drag downward to shrink the staged section.
        app.handle_mouse(mouse(MouseEventKind::Drag(MouseButton::Left), 80, 12));
        assert_ne!(app.staged_pane_height_pct, original);

        // Release persists.
        app.handle_mouse(mouse(MouseEventKind::Up(MouseButton::Left), 80, 12));
        assert_eq!(
            app.engine.config.ui.staged_pane_height_pct,
            app.staged_pane_height_pct
        );
    }

    #[test]
    fn mouse_drag_staged_divider_upward_grows_staged_section() {
        let mut app = test_app(default_bindings());
        install_mouse_layout(&mut app);
        app.mouse_layout.unstaged_list = Some(Rect::new(78, 1, 21, 6));
        app.mouse_layout.staged_list = Some(Rect::new(78, 8, 21, 5));
        app.engine.unstaged_files = vec![changed_file("a.txt", "M", 1, 0)];
        app.engine.staged_files = vec![changed_file("b.txt", "A", 1, 0)];
        let original = app.staged_pane_height_pct;

        // Click divider gap row.
        app.handle_mouse(mouse(MouseEventKind::Down(MouseButton::Left), 80, 7));
        assert!(app.mouse_drag.is_some());

        // Drag upward to grow the staged section.
        app.handle_mouse(mouse(MouseEventKind::Drag(MouseButton::Left), 80, 3));
        assert!(app.staged_pane_height_pct > original);
    }

    #[test]
    fn mouse_drag_commit_divider_updates_height() {
        let mut app = test_app(default_bindings());
        install_mouse_layout(&mut app);
        // staged inner content: rows 9..12 (y=9, height=3)
        // border gap: row 12
        // commit_area: rows 13..19 (y=13, height=6), includes border
        app.mouse_layout.staged_list = Some(Rect::new(78, 9, 21, 3));
        app.mouse_layout.commit_area = Some(Rect::new(77, 13, 23, 6));
        app.engine.staged_files = vec![changed_file("b.txt", "A", 1, 0)];
        let original = app.commit_pane_height_pct;

        // Click on the gap row (12), which is inside the divider zone.
        app.handle_mouse(mouse(MouseEventKind::Down(MouseButton::Left), 80, 12));
        assert!(app.mouse_drag.is_some());

        // Drag upward to grow the commit section.
        app.handle_mouse(mouse(MouseEventKind::Drag(MouseButton::Left), 80, 10));
        assert!(app.commit_pane_height_pct > original);

        // Release persists.
        app.handle_mouse(mouse(MouseEventKind::Up(MouseButton::Left), 80, 10));
        assert_eq!(
            app.engine.config.ui.commit_pane_height_pct,
            app.commit_pane_height_pct
        );
    }

    #[test]
    fn mouse_drag_commit_divider_downward_shrinks_commit_section() {
        let mut app = test_app(default_bindings());
        install_mouse_layout(&mut app);
        app.mouse_layout.staged_list = Some(Rect::new(78, 9, 21, 3));
        app.mouse_layout.commit_area = Some(Rect::new(77, 13, 23, 6));
        app.engine.staged_files = vec![changed_file("b.txt", "A", 1, 0)];
        let original = app.commit_pane_height_pct;

        app.handle_mouse(mouse(MouseEventKind::Down(MouseButton::Left), 80, 12));
        assert!(app.mouse_drag.is_some());

        // Drag downward to shrink the commit section.
        app.handle_mouse(mouse(MouseEventKind::Drag(MouseButton::Left), 80, 16));
        assert!(app.commit_pane_height_pct < original);
    }

    #[test]
    fn mouse_staged_divider_not_detected_without_staged_files() {
        let mut app = test_app(default_bindings());
        install_mouse_layout(&mut app);
        // With no staged files, staged_list is None, so the divider must not appear.
        app.mouse_layout.staged_list = None;
        app.mouse_layout.unstaged_list = Some(Rect::new(78, 1, 21, 18));

        // Click on a row that would be the divider if staged_list existed.
        app.handle_mouse(mouse(MouseEventKind::Down(MouseButton::Left), 80, 9));
        assert!(app.mouse_drag.is_none());
    }

    #[test]
    fn mouse_commit_divider_not_detected_without_staged_files() {
        let mut app = test_app(default_bindings());
        install_mouse_layout(&mut app);
        // No staged files means no staged_list and no commit_area.
        app.mouse_layout.staged_list = None;
        app.mouse_layout.commit_area = None;

        app.handle_mouse(mouse(MouseEventKind::Down(MouseButton::Left), 80, 12));
        assert!(app.mouse_drag.is_none());
    }

    #[test]
    fn a_pane_width_from_config_that_leaves_no_room_clamps_instead_of_underflowing() {
        assert_eq!(
            super::clamp_left_width_pct(20, 90),
            super::MIN_LEFT_WIDTH_PCT
        );
        assert_eq!(
            super::clamp_right_width_pct(30, 90),
            super::MIN_RIGHT_WIDTH_PCT
        );
    }
}
