//! Manual reordering of the agents list's rows, from the `move-agent-*` and
//! `move-terminal-*` palette commands and the mouse drag.

use super::MouseTarget;
use super::{AgentSortMode, App, LeftRow, ListSearchOrder, RowDragState};
use crossterm::event::MouseEvent;
use dux_core::engine::Command;
use dux_core::flat_list::FlatRow;

/// Direction for a manual reorder move in the sidebar.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum MoveDir {
    Up,
    Down,
    Top,
    Bottom,
}

/// Move the item at `idx` within `order` in `dir`, returning the new order; an
/// out-of-range `idx` or a move already at the edge returns it unchanged.
pub(crate) fn move_in_order<T: Clone>(order: &[T], idx: usize, dir: MoveDir) -> Vec<T> {
    let mut out = order.to_vec();
    if idx >= out.len() {
        return out;
    }
    match dir {
        MoveDir::Up => {
            if idx > 0 {
                out.swap(idx, idx - 1);
            }
        }
        MoveDir::Down => {
            if idx + 1 < out.len() {
                out.swap(idx, idx + 1);
            }
        }
        MoveDir::Top => {
            let item = out.remove(idx);
            out.insert(0, item);
        }
        MoveDir::Bottom => {
            let item = out.remove(idx);
            out.push(item);
        }
    }
    out
}

/// Move `active` to the slot `over` occupies in `order`, returning the new order;
/// identical or absent ids return it unchanged, and `over`'s slot is its original index.
pub(crate) fn move_to_target<T: Clone + PartialEq>(order: &[T], active: &T, over: &T) -> Vec<T> {
    let mut out = order.to_vec();
    if active == over {
        return out;
    }
    let (Some(from), Some(to)) = (
        order.iter().position(|item| item == active),
        order.iter().position(|item| item == over),
    ) else {
        return out;
    };
    let item = out.remove(from);
    out.insert(to, item);
    out
}

/// Which gap a drop would land in, as an index into the current row order: gap
/// `n` sits above row `n`, so `0` is above the first row and `len` below the last.
pub(crate) fn drop_marker_boundary(source: usize, hover: usize) -> usize {
    if hover > source { hover + 1 } else { hover }
}

fn already_at_edge_message(kind: &str, dir: MoveDir) -> String {
    let edge = match dir {
        MoveDir::Up | MoveDir::Top => "top",
        MoveDir::Down | MoveDir::Bottom => "bottom",
    };
    format!("That {kind} is already at the {edge} of the list, so nothing moved.")
}

impl App {
    /// Move the selected agent within the list, in the order the user is looking at,
    /// and switch the sort to manual; an edge move says so and changes nothing.
    pub(crate) fn move_selected_agent(&mut self, dir: MoveDir) {
        let Some(session_id) = self.selected_session().map(|s| s.id.clone()) else {
            self.set_error("Select an agent to move.");
            return;
        };
        self.move_list_row(&LeftRow::Agent(session_id), dir, "agent");
    }

    /// Move the selected project or standalone terminal within the list; an agent's
    /// own terminals are ordered in its dock.
    pub(crate) fn move_selected_terminal(&mut self, dir: MoveDir) {
        let Some(terminal_id) = self.selected_terminal_row() else {
            self.set_error(
                "Select a project or standalone terminal in the agents list to move it. An \
                 agent's own terminals are moved along its terminal dock with move-tab-left and \
                 move-tab-right.",
            );
            return;
        };
        self.move_list_row(&LeftRow::Terminal(terminal_id), dir, "terminal");
    }

    /// Refuse a reorder while the search shows some agents out of their usual
    /// order, and say why. Reports whether it refused.
    pub(crate) fn refuse_reorder_during_search(&mut self) -> bool {
        if self.left_search_order == ListSearchOrder::Usual {
            return false;
        }
        self.set_info(dux_core::agent_search::REORDER_REFUSED_DURING_SEARCH);
        true
    }

    fn move_list_row(&mut self, row: &LeftRow, dir: MoveDir, kind: &str) {
        if self.refuse_reorder_during_search() {
            return;
        }
        let order = self.list_drag_baseline();
        if order.len() < 2 {
            self.set_info("Only one row in the list; nothing to reorder.");
            return;
        }
        // A step past a row the list is not showing moves nothing on screen, so the
        // move carries on until it passes a row the user can see.
        let shown = |order: &[LeftRow]| -> Vec<LeftRow> {
            order
                .iter()
                .filter(|candidate| self.left_rows.contains(candidate))
                .cloned()
                .collect()
        };
        let before = shown(&order);
        let mut new_order = order.clone();
        loop {
            let Some(idx) = new_order.iter().position(|candidate| candidate == row) else {
                return;
            };
            let next = move_in_order(&new_order, idx, dir);
            if next == new_order {
                break;
            }
            new_order = next;
            if shown(&new_order) != before {
                break;
            }
        }
        if shown(&new_order) == before {
            self.set_info(already_at_edge_message(kind, dir));
            return;
        }
        self.apply_list_order(&order, &new_order, row);
    }

    /// The complete row order a move or a drop is computed against, in the order the
    /// user sees it; the twin of the web's `listDragBaseline`, so a drop lands alike.
    pub(crate) fn list_drag_baseline(&self) -> Vec<LeftRow> {
        let mode = AgentSortMode::from_config_str(&self.engine.config.ui.agent_sort);
        let terminal_ids = self.list_terminal_ids();
        let terminals = self.list_terminal_facts(&terminal_ids);
        let row = |flat: FlatRow| match flat {
            FlatRow::Agent(i) => LeftRow::Agent(self.engine.sessions[i].id.clone()),
            FlatRow::Terminal(i) => LeftRow::Terminal(terminal_ids[i].clone()),
        };
        if mode == AgentSortMode::Manual {
            return dux_core::flat_list::manual_rows(&self.engine.sessions, &terminals)
                .into_iter()
                .map(row)
                .collect();
        }
        // The same "working or waiting on you" mask the sidebar builds its rows
        // with, so the baseline and the screen agree about the active float.
        let hot: Vec<bool> = self
            .engine
            .sessions
            .iter()
            .map(|s| dux_core::flat_list::agent_is_hot(self.engine.session_status(&s.id)))
            .collect();
        let has_terminal: Vec<bool> = self
            .engine
            .sessions
            .iter()
            .map(|s| self.session_terminal_count(&s.id) > 0)
            .collect();
        let order = dux_core::flat_list::order_rows(
            &self.engine.sessions,
            &terminals,
            mode.to_flat_sort_mode(),
            &dux_core::flat_list::AgentRowFacts {
                is_hot: &|i| hot[i],
                is_visible: &|_| true,
                has_running_terminal: &|i| has_terminal[i],
            },
            &|_| true,
        );
        order
            .main
            .into_iter()
            .map(row)
            .chain(
                order
                    .inactive
                    .into_iter()
                    .map(|i| LeftRow::Agent(self.engine.sessions[i].id.clone())),
            )
            .collect()
    }

    /// Apply a new list order, switching the sort to manual, persisting the agents'
    /// order and selecting `follow`; `new_order` equal to `baseline` is a no-op.
    pub(crate) fn apply_list_order(
        &mut self,
        baseline: &[LeftRow],
        new_order: &[LeftRow],
        follow: &LeftRow,
    ) {
        if new_order == baseline {
            return;
        }
        let sort_changed = self.engine.config.ui.agent_sort != "manual";
        self.engine.set_agent_sort("manual");
        if sort_changed {
            self.notify_companion(&dux_core::engine::EventReaction::SettingsChanged);
        }
        let agents = |order: &[LeftRow]| -> Vec<String> {
            order
                .iter()
                .filter_map(|row| match row {
                    LeftRow::Agent(id) => Some(id.clone()),
                    LeftRow::Terminal(_) | LeftRow::InactiveToggle => None,
                })
                .collect()
        };
        let agent_order = agents(new_order);
        let stored: Vec<String> = self.engine.sessions.iter().map(|s| s.id.clone()).collect();
        if agent_order != stored {
            match self.engine.apply(Command::ReorderAgents {
                session_ids: agent_order,
            }) {
                Ok(reaction) => self.apply_reaction(reaction),
                Err(err) => {
                    self.set_error(format!("Could not reorder the list: {err}"));
                    return;
                }
            }
        }
        let mut after: Option<String> = None;
        let mut terminal_order: Vec<String> = Vec::new();
        for row in new_order {
            match row {
                LeftRow::Agent(id) => after = Some(id.clone()),
                LeftRow::Terminal(id) => {
                    self.engine.place_terminal_in_list(id, after.clone());
                    terminal_order.push(id.clone());
                }
                LeftRow::InactiveToggle => {}
            }
        }
        let mut docked: Vec<(&String, u64)> = self
            .engine
            .companion_terminals
            .iter()
            .filter(|(id, _)| !terminal_order.contains(id))
            .map(|(id, terminal)| (id, terminal.sort_order))
            .collect();
        docked.sort_by_key(|(_, order)| *order);
        let docked: Vec<String> = docked.into_iter().map(|(id, _)| id.clone()).collect();
        terminal_order.extend(docked);
        if let Err(err) = self.reorder_list_terminals(terminal_order) {
            self.set_error(format!("Could not reorder the list: {err}"));
            return;
        }
        self.rebuild_left_items();
        if let Some(pos) = self.left_rows.iter().position(|row| row == follow) {
            self.selected_left = pos;
            self.reconcile_center_target();
        }
        self.set_info("Reordered the agents list. Sorting is now manual.");
    }

    /// Arm a drag-to-reorder gesture on the pressed row; it becomes a drag only
    /// when the pointer reaches another row, and an un-reorderable row arms nothing.
    pub(super) fn arm_row_drag(&mut self, index: usize) {
        if self.panes.left_collapsed {
            // The collapsed rail is a column of glyphs: there is no room to show a
            // row being carried or a gap opening, so it does not drag.
            self.row_drag = None;
            return;
        }
        self.row_drag = self.row_drag_id(index).map(|source_id| RowDragState {
            source: index,
            source_id,
            hover: None,
            hover_id: None,
            promoted: false,
        });
    }

    /// What is in row `index` when a drag may pick it up or drop onto it; `None`
    /// makes the tail, the toggle and an out-of-range index unreachable.
    fn row_drag_id(&self, index: usize) -> Option<LeftRow> {
        if !self.is_reorderable_left_item(index) {
            return None;
        }
        self.left_rows.get(index).cloned()
    }

    /// The row the pointer is over, drop target or not: the promotion threshold
    /// asks about the rect, not whether a drop there would mean anything.
    fn row_drag_target_row(&self, mouse: MouseEvent) -> Option<usize> {
        match self.mouse_target(mouse.column, mouse.row) {
            Some(MouseTarget::LeftRow(index)) => Some(index),
            _ => None,
        }
    }

    /// Track the pointer while a row drag is armed: the gesture becomes a drag the
    /// moment it leaves the source row, and `hover` is `None` where a drop means nothing.
    pub(super) fn continue_row_drag(&mut self, mouse: MouseEvent) {
        let Some(mut drag) = self.row_drag.clone() else {
            return;
        };
        let over_row = self.row_drag_target_row(mouse);
        if !drag.promoted {
            let still_home = over_row == Some(drag.source);
            if still_home {
                return;
            }
            drag.promoted = true;
            // The press is a drag now, so it can no longer be half a double click;
            // the mouse-click record is cleared before the next press can pair with it.
            self.last_mouse_click = None;
        }
        let target = over_row
            .filter(|index| *index != drag.source)
            .and_then(|index| self.row_drag_id(index).map(|id| (index, id)));
        drag.hover = target.as_ref().map(|(index, _)| *index);
        drag.hover_id = target.map(|(_, id)| id);
        self.row_drag = Some(drag);
    }

    /// Retire the row drag on release and apply the reorder when it ended on a
    /// drop target, handing the engine the whole list the web would send.
    pub(super) fn finish_row_drag(&mut self) {
        let Some(drag) = self.row_drag.take() else {
            return;
        };
        if !drag.promoted {
            return;
        }
        let (Some(hover), Some(target_id)) = (drag.hover, drag.hover_id.clone()) else {
            return;
        };
        // The list can be rebuilt under a held button, so the gesture is keyed by
        // id; a source row that changed drops the drag quietly rather than moving the wrong row.
        if self.row_drag_id(drag.source).as_ref() != Some(&drag.source_id)
            || self.row_drag_id(hover).as_ref() != Some(&target_id)
        {
            return;
        }
        if self.refuse_reorder_during_search() {
            return;
        }
        let baseline = self.list_drag_baseline();
        let next = super::reorder::move_to_target(&baseline, &drag.source_id, &target_id);
        self.apply_list_order(&baseline, &next, &drag.source_id);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    use crate::app::TextInput;
    use crate::app::test_support::*;
    use chrono::Utc;
    use crossterm::event::{KeyCode, KeyEvent, KeyModifiers, MouseButton, MouseEventKind};

    /// The marker boundary and the drop must agree: for every source/hover pair,
    /// the row the drop actually lands on the far side of is the row the boundary
    /// names. This is the pin that keeps the painted line honest about where the
    /// release will put the row.
    #[test]
    fn the_marker_boundary_names_the_gap_the_drop_lands_in() {
        let ids = vec!["a", "b", "c", "d", "e"];
        for source in 0..ids.len() {
            for hover in 0..ids.len() {
                if hover == source {
                    continue;
                }
                let next = move_to_target(&ids, &ids[source], &ids[hover]);
                let landed = next
                    .iter()
                    .position(|id| *id == ids[source])
                    .expect("the moved row is still in the list");
                // The other rows, in their unchanged order: the boundary counts
                // gaps in the ORIGINAL list, so translate the landing slot into
                // the same terms by counting how many originals precede it.
                let boundary = drop_marker_boundary(source, hover);
                let originals_before = next
                    .iter()
                    .take(landed)
                    .filter(|id| **id != ids[source])
                    .count();
                let expected = if boundary > source {
                    // The source itself sat before the gap in the original list.
                    originals_before + 1
                } else {
                    originals_before
                };
                assert_eq!(
                    boundary, expected,
                    "source {source} hovering {hover} lands as {next:?}",
                );
            }
        }
    }

    /// `move_to_target` is the twin of the web's `moveItem`; these are its own
    /// test vectors, so a change to one language that is not mirrored fails here.
    #[test]
    fn move_to_target_moves_an_item_forward_to_the_over_slot() {
        assert_eq!(
            move_to_target(&["a", "b", "c", "d"], &"a", &"c"),
            vec!["b", "c", "a", "d"]
        );
    }

    #[test]
    fn move_to_target_moves_an_item_backward_to_the_over_slot() {
        assert_eq!(
            move_to_target(&["a", "b", "c", "d"], &"d", &"b"),
            vec!["a", "d", "b", "c"]
        );
    }

    #[test]
    fn move_to_target_is_a_no_op_for_the_same_item_or_a_missing_one() {
        assert_eq!(
            move_to_target(&["a", "b", "c"], &"b", &"b"),
            vec!["a", "b", "c"]
        );
        assert_eq!(move_to_target(&["a", "b"], &"x", &"a"), vec!["a", "b"]);
        assert_eq!(move_to_target(&["a", "b"], &"a", &"x"), vec!["a", "b"]);
    }

    #[test]
    fn move_up_swaps_with_the_previous_item() {
        assert_eq!(
            move_in_order(&["a", "b", "c"], 1, MoveDir::Up),
            vec!["b", "a", "c"]
        );
    }

    #[test]
    fn move_up_at_the_top_is_a_no_op() {
        assert_eq!(
            move_in_order(&["a", "b", "c"], 0, MoveDir::Up),
            vec!["a", "b", "c"]
        );
    }

    #[test]
    fn move_down_swaps_with_the_next_item() {
        assert_eq!(
            move_in_order(&["a", "b", "c"], 1, MoveDir::Down),
            vec!["a", "c", "b"]
        );
    }

    #[test]
    fn move_down_at_the_bottom_is_a_no_op() {
        assert_eq!(
            move_in_order(&["a", "b", "c"], 2, MoveDir::Down),
            vec!["a", "b", "c"]
        );
    }

    #[test]
    fn move_top_brings_the_item_to_the_front_keeping_the_rest_in_order() {
        assert_eq!(
            move_in_order(&["a", "b", "c", "d"], 2, MoveDir::Top),
            vec!["c", "a", "b", "d"]
        );
    }

    #[test]
    fn move_bottom_sends_the_item_to_the_end_keeping_the_rest_in_order() {
        assert_eq!(
            move_in_order(&["a", "b", "c", "d"], 1, MoveDir::Bottom),
            vec!["a", "c", "d", "b"]
        );
    }

    #[test]
    fn an_out_of_range_index_leaves_the_order_unchanged() {
        assert_eq!(move_in_order(&["a", "b"], 5, MoveDir::Up), vec!["a", "b"]);
    }

    #[test]
    fn the_second_press_of_a_double_click_arms_no_drag() {
        let mut app = drag_test_app();
        let x = app.mouse_layout.left_list.x;
        let y = left_row_y(&app, 1);

        app.handle_mouse(mouse(MouseEventKind::Down(MouseButton::Left), x, y));
        app.handle_mouse(mouse(MouseEventKind::Up(MouseButton::Left), x, y));
        app.handle_mouse(mouse(MouseEventKind::Down(MouseButton::Left), x, y));

        assert!(
            app.row_drag.is_none(),
            "the activating press must not leave a gesture behind",
        );
    }

    #[test]
    fn a_press_on_the_inactive_toggle_arms_no_drag() {
        let mut app = drag_test_app();
        let x = app.mouse_layout.left_list.x;
        // Item 3 is the Inactive toggle (three active agents above it).
        let y = left_row_y(&app, 3);

        app.handle_mouse(mouse(MouseEventKind::Down(MouseButton::Left), x, y));

        assert!(app.row_drag.is_none(), "the tail toggle is not draggable");
    }

    #[test]
    fn a_live_drag_over_the_inactive_tail_or_back_home_has_no_drop_target() {
        let mut app = drag_test_app();
        let x = app.mouse_layout.left_list.x;

        app.handle_mouse(mouse(
            MouseEventKind::Down(MouseButton::Left),
            x,
            left_row_y(&app, 0),
        ));
        app.handle_mouse(mouse(
            MouseEventKind::Drag(MouseButton::Left),
            x,
            left_row_y(&app, 2),
        ));
        // Over the Inactive toggle: not a drop target.
        app.handle_mouse(mouse(
            MouseEventKind::Drag(MouseButton::Left),
            x,
            left_row_y(&app, 3),
        ));
        assert_eq!(app.row_drag.as_ref().expect("live").hover, None);

        // Back over the source row: dropping there would mean nothing either.
        app.handle_mouse(mouse(
            MouseEventKind::Drag(MouseButton::Left),
            x,
            left_row_y(&app, 0),
        ));
        assert_eq!(app.row_drag.as_ref().expect("live").hover, None);
    }

    #[test]
    fn a_host_resize_retires_a_live_row_drag() {
        let mut app = drag_test_app();
        app.row_drag = Some(crate::app::RowDragState {
            source: 0,
            source_id: LeftRow::Agent("s1".to_string()),
            hover: Some(1),
            hover_id: Some(LeftRow::Agent("s2".to_string())),
            promoted: true,
        });

        app.handle_terminal_event(crossterm::event::Event::Resize(80, 24));

        assert!(app.row_drag.is_none());
    }

    #[test]
    fn focus_loss_retires_a_live_row_drag() {
        let mut app = drag_test_app();
        app.row_drag = Some(crate::app::RowDragState {
            source: 0,
            source_id: LeftRow::Agent("s1".to_string()),
            hover: Some(1),
            hover_id: Some(LeftRow::Agent("s2".to_string())),
            promoted: true,
        });

        app.handle_terminal_event(crossterm::event::Event::FocusLost);

        assert!(app.row_drag.is_none());
    }

    #[test]
    fn a_keystroke_retires_a_live_row_drag() {
        let mut app = drag_test_app();
        app.row_drag = Some(crate::app::RowDragState {
            source: 0,
            source_id: LeftRow::Agent("s1".to_string()),
            hover: Some(1),
            hover_id: Some(LeftRow::Agent("s2".to_string())),
            promoted: true,
        });

        app.handle_key(KeyEvent::new(KeyCode::Char('j'), KeyModifiers::NONE))
            .expect("key handled");

        assert!(app.row_drag.is_none());
    }

    #[test]
    fn escape_cancels_a_live_row_drag_and_goes_no_further() {
        let mut app = drag_test_app();
        app.selected_left = 1;
        app.row_drag = Some(crate::app::RowDragState {
            source: 1,
            source_id: LeftRow::Agent("s2".to_string()),
            hover: Some(2),
            hover_id: Some(LeftRow::Agent("s3".to_string())),
            promoted: true,
        });

        app.handle_key(KeyEvent::new(KeyCode::Esc, KeyModifiers::NONE))
            .expect("key handled");

        assert!(app.row_drag.is_none(), "the cancel key retires the gesture");
        let order: Vec<&str> = app.engine.sessions.iter().map(|s| s.id.as_str()).collect();
        assert_eq!(
            order,
            vec!["s1", "s2", "s3", "s4"],
            "cancelling restores nothing because nothing had changed yet",
        );
    }

    #[test]
    fn a_new_press_replaces_a_live_row_drag() {
        let mut app = drag_test_app();
        let x = app.mouse_layout.left_list.x;
        app.row_drag = Some(crate::app::RowDragState {
            source: 0,
            source_id: LeftRow::Agent("s1".to_string()),
            hover: Some(2),
            hover_id: Some(LeftRow::Agent("s3".to_string())),
            promoted: true,
        });

        app.handle_mouse(mouse(
            MouseEventKind::Down(MouseButton::Left),
            x,
            left_row_y(&app, 2),
        ));

        let drag = app
            .row_drag
            .as_ref()
            .expect("the new press arms its own gesture");
        assert_eq!(drag.source, 2);
        assert!(!drag.promoted);
        assert_eq!(drag.hover, None);
    }

    #[test]
    fn the_drag_baseline_follows_the_displayed_order_and_stays_verbatim_in_manual() {
        let mut app = drag_test_app();
        // Stored order s1, s2, s3, s4 with s4 detached.
        app.engine.config.ui.agent_sort = "name_desc".to_string();
        assert_eq!(
            app.list_drag_baseline(),
            ["s3", "s2", "s1", "s4"].map(|id| LeftRow::Agent(id.to_string())),
            "a computed sort shows the sorted main list, then the quiet tail",
        );

        app.engine.config.ui.agent_sort = "manual".to_string();
        assert_eq!(
            app.list_drag_baseline(),
            ["s1", "s2", "s3", "s4"].map(|id| LeftRow::Agent(id.to_string())),
            "manual takes the stored order verbatim, as the web's drags do",
        );
    }

    #[test]
    fn a_drop_is_refused_while_the_search_has_reordered_the_list() {
        let mut app = filtered_by_repository("active", "infra");
        install_mouse_layout(&mut app);
        let x = app.mouse_layout.left_list.x;

        // Drag the first row shown (s2) onto the second (s1).
        app.handle_mouse(mouse(
            MouseEventKind::Down(MouseButton::Left),
            x,
            left_row_y(&app, 0),
        ));
        app.handle_mouse(mouse(
            MouseEventKind::Drag(MouseButton::Left),
            x,
            left_row_y(&app, 1),
        ));
        app.handle_mouse(mouse(
            MouseEventKind::Up(MouseButton::Left),
            x,
            left_row_y(&app, 1),
        ));

        assert_eq!(stored_order(&app), vec!["s1", "s2", "s3", "s4"]);
        assert_eq!(app.engine.config.ui.agent_sort, "active");
        assert_eq!(
            app.status.message(),
            dux_core::agent_search::REORDER_REFUSED_DURING_SEARCH
        );
    }

    #[test]
    fn a_drop_on_another_row_reorders_the_whole_list_and_switches_to_manual() {
        let mut app = drag_test_app();
        app.engine.config.ui.agent_sort = "active".to_string();
        let x = app.mouse_layout.left_list.x;

        // Drag the first agent onto the third row and release there.
        app.handle_mouse(mouse(
            MouseEventKind::Down(MouseButton::Left),
            x,
            left_row_y(&app, 0),
        ));
        app.handle_mouse(mouse(
            MouseEventKind::Drag(MouseButton::Left),
            x,
            left_row_y(&app, 2),
        ));
        app.handle_mouse(mouse(
            MouseEventKind::Up(MouseButton::Left),
            x,
            left_row_y(&app, 2),
        ));

        let order: Vec<&str> = app.engine.sessions.iter().map(|s| s.id.as_str()).collect();
        assert_eq!(
            order,
            vec!["s2", "s3", "s1", "s4"],
            "the dropped agent takes the target's slot and the quiet agent keeps its place",
        );
        assert_eq!(app.engine.config.ui.agent_sort, "manual");
        assert_eq!(
            app.status.most_recent_tui().map(|(_, text)| text),
            Some("Reordered the agents list. Sorting is now manual.".to_string()),
        );
        assert!(app.row_drag.is_none(), "the drop retires the gesture");
    }

    #[test]
    fn a_drop_back_on_the_source_row_reorders_nothing_and_says_nothing() {
        let mut app = drag_test_app();
        app.engine.config.ui.agent_sort = "active".to_string();
        let x = app.mouse_layout.left_list.x;

        app.handle_mouse(mouse(
            MouseEventKind::Down(MouseButton::Left),
            x,
            left_row_y(&app, 0),
        ));
        app.handle_mouse(mouse(
            MouseEventKind::Drag(MouseButton::Left),
            x,
            left_row_y(&app, 2),
        ));
        // Back home before releasing.
        app.handle_mouse(mouse(
            MouseEventKind::Drag(MouseButton::Left),
            x,
            left_row_y(&app, 0),
        ));
        app.handle_mouse(mouse(
            MouseEventKind::Up(MouseButton::Left),
            x,
            left_row_y(&app, 0),
        ));

        let order: Vec<&str> = app.engine.sessions.iter().map(|s| s.id.as_str()).collect();
        assert_eq!(order, vec!["s1", "s2", "s3", "s4"]);
        assert_eq!(
            app.engine.config.ui.agent_sort, "active",
            "a drop that changes nothing must not take the list off its sort",
        );
        assert_eq!(
            app.status.most_recent_tui().map(|(_, text)| text),
            None,
            "nothing happened, so nothing is announced",
        );
    }

    #[test]
    fn a_drop_under_a_live_filter_still_sends_every_agent() {
        let mut app = test_app(default_bindings());
        let now = Utc::now();
        app.engine.sessions.clear();
        for id in ["alpha", "zulu", "alto"] {
            app.engine
                .sessions
                .push(filter_test_session(id, id, "p1", now));
        }
        let mut quiet = filter_test_session("omega", "omega", "p1", now);
        quiet.status = crate::model::SessionStatus::Detached;
        app.engine.sessions.push(quiet);
        app.engine.config.ui.agent_sort = "active".to_string();
        // A query that leaves two rows on screen and hides the other two.
        app.agent_filter = Some(TextInput::with_text("al".to_string()));
        app.rebuild_left_items();
        install_mouse_layout(&mut app);
        assert_eq!(app.left_items().len(), 2, "only alpha and alto are visible");

        let x = app.mouse_layout.left_list.x;
        app.handle_mouse(mouse(
            MouseEventKind::Down(MouseButton::Left),
            x,
            left_row_y(&app, 1),
        ));
        app.handle_mouse(mouse(
            MouseEventKind::Drag(MouseButton::Left),
            x,
            left_row_y(&app, 0),
        ));
        app.handle_mouse(mouse(
            MouseEventKind::Up(MouseButton::Left),
            x,
            left_row_y(&app, 0),
        ));

        let order: Vec<&str> = app.engine.sessions.iter().map(|s| s.id.as_str()).collect();
        assert_eq!(
            order,
            vec!["alto", "alpha", "zulu", "omega"],
            "the persisted order is total: the rows the query hides keep their places",
        );
    }

    #[test]
    fn a_drop_in_a_computed_sort_mode_reorders_what_the_screen_shows() {
        let mut app = drag_test_app();
        // Name-descending display order is s3, s2, s1 over a stored s1, s2, s3.
        app.engine.config.ui.agent_sort = "name_desc".to_string();
        app.rebuild_left_items();
        let x = app.mouse_layout.left_list.x;

        // Drag the top row (s3 on screen) onto the third row (s1 on screen).
        app.handle_mouse(mouse(
            MouseEventKind::Down(MouseButton::Left),
            x,
            left_row_y(&app, 0),
        ));
        app.handle_mouse(mouse(
            MouseEventKind::Drag(MouseButton::Left),
            x,
            left_row_y(&app, 2),
        ));
        app.handle_mouse(mouse(
            MouseEventKind::Up(MouseButton::Left),
            x,
            left_row_y(&app, 2),
        ));

        let order: Vec<&str> = app.engine.sessions.iter().map(|s| s.id.as_str()).collect();
        assert_eq!(
            order,
            vec!["s2", "s1", "s3", "s4"],
            "the move is computed against the displayed order, not the stored one",
        );
        assert_eq!(app.engine.config.ui.agent_sort, "manual");
    }

    #[test]
    fn a_drop_on_another_terminal_row_reorders_the_terminals() {
        let mut app = terminal_drag_test_app();
        app.engine.config.ui.agent_sort = "active".to_string();

        // Drag the third terminal onto the first row.
        drag_left_row(&mut app, 2, 0);

        assert_eq!(list_terminal_order(&app), vec!["t3", "t1", "t2"]);
        assert_eq!(app.engine.config.ui.agent_sort, "manual");
        assert_eq!(
            app.status.most_recent_tui().map(|(_, text)| text),
            Some("Reordered the agents list. Sorting is now manual.".to_string()),
        );
        assert_eq!(
            app.selected_terminal_row().as_deref(),
            Some("t3"),
            "the selection follows the terminal that moved",
        );
    }

    #[test]
    fn a_terminal_dropped_on_an_agent_row_lands_among_the_agents() {
        let mut app = terminal_drag_test_app();
        app.engine.config.ui.agent_sort = "active".to_string();

        // t1 travels down onto s2, so it lands in the gap below s2.
        drag_left_row(&mut app, 0, 4);

        assert_eq!(
            app.left_rows[..6],
            [
                LeftRow::Terminal("t2".to_string()),
                LeftRow::Terminal("t3".to_string()),
                LeftRow::Agent("s1".to_string()),
                LeftRow::Agent("s2".to_string()),
                LeftRow::Terminal("t1".to_string()),
                LeftRow::Agent("s3".to_string()),
            ],
        );
        let agents: Vec<&str> = app.engine.sessions.iter().map(|s| s.id.as_str()).collect();
        assert_eq!(
            agents,
            vec!["s1", "s2", "s3", "s4"],
            "moving a terminal leaves the agents' stored order alone",
        );
        assert_eq!(app.engine.config.ui.agent_sort, "manual");
    }

    #[test]
    fn an_agent_dropped_on_a_terminal_row_moves_past_it() {
        let mut app = terminal_drag_test_app();
        app.engine.config.ui.agent_sort = "active".to_string();

        // s1 travels up onto t2, so it lands in the gap above t2.
        drag_left_row(&mut app, 3, 1);

        assert_eq!(
            app.left_rows[..6],
            [
                LeftRow::Terminal("t1".to_string()),
                LeftRow::Agent("s1".to_string()),
                LeftRow::Terminal("t2".to_string()),
                LeftRow::Terminal("t3".to_string()),
                LeftRow::Agent("s2".to_string()),
                LeftRow::Agent("s3".to_string()),
            ],
        );
        assert_eq!(app.engine.config.ui.agent_sort, "manual");
    }

    #[test]
    fn a_terminal_drop_under_a_live_filter_still_keeps_every_terminal_in_order() {
        let mut app = terminal_drag_test_app();
        app.engine.config.ui.agent_sort = "active".to_string();
        // Only t1 and t3 match the query, so the list shows those two while t2
        // stays in the order underneath.
        for (id, label) in [("t1", "alpha one"), ("t2", "shell"), ("t3", "alpha three")] {
            if let Some(terminal) = app.engine.companion_terminals.get_mut(id) {
                terminal.label = label.to_string();
            }
        }
        app.agent_filter = Some(TextInput::with_text("alpha".to_string()));
        app.rebuild_left_items();
        assert_eq!(
            app.left_rows,
            vec![
                LeftRow::Terminal("t1".to_string()),
                LeftRow::Terminal("t3".to_string()),
            ],
            "only the matching terminals are rows",
        );

        drag_left_row(&mut app, 1, 0);

        assert_eq!(
            list_terminal_order(&app),
            vec!["t3", "t1", "t2"],
            "the hidden terminal keeps its place in the total order",
        );
    }

    #[test]
    fn a_press_anywhere_retires_a_gesture_whose_release_never_arrived() {
        let mut app = drag_test_app();
        app.engine.config.ui.agent_sort = "active".to_string();
        let x = app.mouse_layout.left_list.x;

        // A real drag, and then no release: the release landed somewhere that
        // swallowed it (the take-over card covering the center pane is the case
        // this really happens in, covered by
        // `a_release_swallowed_by_the_card_cannot_reorder_later`).
        app.handle_mouse(mouse(
            MouseEventKind::Down(MouseButton::Left),
            x,
            left_row_y(&app, 0),
        ));
        app.handle_mouse(mouse(
            MouseEventKind::Drag(MouseButton::Left),
            x,
            left_row_y(&app, 2),
        ));
        assert!(app.row_drag.is_some(), "the gesture is live");

        // An unrelated click in another pane. Its press must retire the stale
        // gesture, so its release reorders nothing.
        let files = app.mouse_layout.unstaged_list.expect("files pane rect");
        app.handle_mouse(mouse(
            MouseEventKind::Down(MouseButton::Left),
            files.x,
            files.y,
        ));
        assert!(
            app.row_drag.is_none(),
            "a new press retires the old gesture"
        );
        app.handle_mouse(mouse(
            MouseEventKind::Up(MouseButton::Left),
            files.x,
            files.y,
        ));

        let order: Vec<&str> = app.engine.sessions.iter().map(|s| s.id.as_str()).collect();
        assert_eq!(
            order,
            vec!["s1", "s2", "s3", "s4"],
            "a click in another pane must never finish an abandoned drag",
        );
        assert_eq!(app.engine.config.ui.agent_sort, "active");
    }

    #[test]
    fn an_agent_list_that_changes_under_a_drag_drops_nothing() {
        let mut app = drag_test_app();
        app.engine.config.ui.agent_sort = "active".to_string();
        let x = app.mouse_layout.left_list.x;

        app.handle_mouse(mouse(
            MouseEventKind::Down(MouseButton::Left),
            x,
            left_row_y(&app, 0),
        ));
        app.handle_mouse(mouse(
            MouseEventKind::Drag(MouseButton::Left),
            x,
            left_row_y(&app, 2),
        ));

        // The list is rebuilt under the pointer while the button is still down
        // (an agent attaches, exits, or arrives), so every row index the gesture
        // is holding now names a different agent.
        app.engine.sessions.swap(0, 1);
        app.rebuild_left_items();

        app.handle_mouse(mouse(
            MouseEventKind::Up(MouseButton::Left),
            x,
            left_row_y(&app, 2),
        ));

        let order: Vec<&str> = app.engine.sessions.iter().map(|s| s.id.as_str()).collect();
        assert_eq!(
            order,
            vec!["s2", "s1", "s3", "s4"],
            "only the change that happened under the drag is in the order",
        );
        assert_eq!(
            app.engine.config.ui.agent_sort, "active",
            "a refused drop must not take the list off its sort",
        );
        assert_eq!(
            app.status.most_recent_tui().map(|(_, text)| text),
            None,
            "a gesture the list outran is dropped quietly",
        );
    }

    #[test]
    fn a_terminal_list_that_changes_under_a_drag_drops_nothing() {
        let mut app = terminal_drag_test_app();
        app.engine.config.ui.agent_sort = "active".to_string();
        // A fourth terminal, so that losing one still leaves every row index the
        // gesture holds IN range but pointing at a different terminal.
        add_terminal(&mut app, "t4", dux_core::model::TerminalOwner::Standalone);
        let x = app.mouse_layout.left_list.x;

        app.handle_mouse(mouse(
            MouseEventKind::Down(MouseButton::Left),
            x,
            left_row_y(&app, 2),
        ));
        app.handle_mouse(mouse(
            MouseEventKind::Drag(MouseButton::Left),
            x,
            left_row_y(&app, 0),
        ));

        // A terminal exits while the button is down, so the rows shift up.
        app.engine.companion_terminals.remove("t1");
        app.rebuild_left_items();

        app.handle_mouse(mouse(
            MouseEventKind::Up(MouseButton::Left),
            x,
            left_row_y(&app, 0),
        ));

        assert_eq!(
            list_terminal_order(&app),
            vec!["t2", "t3", "t4"],
            "the survivors keep their order; no row the gesture never named is moved",
        );
        assert_eq!(app.engine.config.ui.agent_sort, "active");
    }

    #[test]
    fn leaving_the_source_row_promotes_the_gesture_even_with_nothing_under_it() {
        let mut app = drag_test_app();
        let x = app.mouse_layout.left_list.x;

        app.handle_mouse(mouse(
            MouseEventKind::Down(MouseButton::Left),
            x,
            left_row_y(&app, 0),
        ));
        // Straight onto the Inactive toggle, which is not a drop target: the
        // gesture is a drag now, it just has nowhere to land.
        app.handle_mouse(mouse(
            MouseEventKind::Drag(MouseButton::Left),
            x,
            left_row_y(&app, 3),
        ));

        let drag = app.row_drag.as_ref().expect("gesture still live");
        assert!(drag.promoted, "the pointer left the row it pressed on");
        assert_eq!(drag.hover, None, "there is nothing there to drop onto");
        assert!(
            app.last_mouse_click.is_none(),
            "a promoted press can no longer pair into a double click",
        );

        app.handle_mouse(mouse(
            MouseEventKind::Up(MouseButton::Left),
            x,
            left_row_y(&app, 3),
        ));
        let order: Vec<&str> = app.engine.sessions.iter().map(|s| s.id.as_str()).collect();
        assert_eq!(
            order,
            vec!["s1", "s2", "s3", "s4"],
            "a drop on nothing moves nothing"
        );
    }

    #[test]
    fn the_collapsed_rail_arms_no_drag() {
        let mut app = drag_test_app();
        app.panes.left_collapsed = true;

        app.handle_mouse(mouse(
            MouseEventKind::Down(MouseButton::Left),
            app.mouse_layout.left_list.x,
            left_row_y(&app, 0),
        ));

        assert!(
            app.row_drag.is_none(),
            "the rail is too narrow to show a row moving, so it does not drag",
        );
    }

    #[test]
    fn apply_list_order_reorders_flips_to_manual_and_follows_the_agent() {
        let mut app = test_app(default_bindings());
        let now = Utc::now();
        app.engine.sessions.clear();
        for id in ["s1", "s2", "s3"] {
            app.engine
                .sessions
                .push(filter_test_session(id, id, "p1", now));
        }
        app.engine.config.ui.agent_sort = "active".to_string();
        app.rebuild_left_items();
        let rows = |ids: &[&str]| -> Vec<LeftRow> {
            ids.iter()
                .map(|id| LeftRow::Agent((*id).to_string()))
                .collect()
        };

        app.apply_list_order(
            &rows(&["s1", "s2", "s3"]),
            &rows(&["s3", "s1", "s2"]),
            &LeftRow::Agent("s3".to_string()),
        );

        let order: Vec<&str> = app.engine.sessions.iter().map(|s| s.id.as_str()).collect();
        assert_eq!(order, vec!["s3", "s1", "s2"]);
        assert_eq!(app.engine.config.ui.agent_sort, "manual");
        assert_eq!(app.selected_session().map(|s| s.id.as_str()), Some("s3"));
    }

    #[test]
    fn apply_list_order_is_a_no_op_when_the_order_matches_its_baseline() {
        let mut app = test_app(default_bindings());
        let now = Utc::now();
        app.engine.sessions.clear();
        for id in ["s1", "s2"] {
            app.engine
                .sessions
                .push(filter_test_session(id, id, "p1", now));
        }
        app.engine.config.ui.agent_sort = "active".to_string();
        app.rebuild_left_items();
        let baseline = vec![
            LeftRow::Agent("s1".to_string()),
            LeftRow::Agent("s2".to_string()),
        ];

        app.apply_list_order(&baseline, &baseline, &baseline[0]);

        assert_eq!(
            app.engine.config.ui.agent_sort, "active",
            "an unchanged order must not take the list off its computed sort",
        );
    }

    #[test]
    fn execute_command_routes_move_agent_top_to_the_handler() {
        let mut app = test_app(default_bindings());
        let now = Utc::now();
        app.engine.sessions.clear();
        app.engine
            .sessions
            .push(filter_test_session("s1", "b1", "p1", now));
        app.engine
            .sessions
            .push(filter_test_session("s2", "b2", "p1", now));
        app.engine
            .sessions
            .push(filter_test_session("s3", "b3", "p1", now));
        app.engine.config.ui.agent_sort = "manual".to_string();
        app.rebuild_left_items();
        app.selected_left = 2; // s3

        app.execute_command("move-agent-top").unwrap();

        let order: Vec<&str> = app.engine.sessions.iter().map(|s| s.id.as_str()).collect();
        assert_eq!(order, vec!["s3", "s1", "s2"]);
    }

    #[test]
    fn move_agent_up_at_the_top_is_a_no_op() {
        let mut app = test_app(default_bindings());
        let now = Utc::now();
        app.engine.sessions.clear();
        app.engine
            .sessions
            .push(filter_test_session("s1", "b1", "p1", now));
        app.engine
            .sessions
            .push(filter_test_session("s2", "b2", "p1", now));
        app.engine.config.ui.agent_sort = "active".to_string();
        app.rebuild_left_items();
        app.selected_left = 0; // s1, already at the top

        app.move_selected_agent(crate::app::reorder::MoveDir::Up);

        let order: Vec<&str> = app.engine.sessions.iter().map(|s| s.id.as_str()).collect();
        assert_eq!(order, vec!["s1", "s2"]);
        // A no-op move must not flip an unrelated sort mode to manual.
        assert_eq!(app.engine.config.ui.agent_sort, "active");
    }

    /// Press on row `from`, drag onto row `to`, and release there.
    fn drag_left_row(app: &mut App, from: usize, to: usize) {
        let x = app.mouse_layout.left_list.x;
        app.handle_mouse(mouse(
            MouseEventKind::Down(MouseButton::Left),
            x,
            left_row_y(app, from),
        ));
        app.handle_mouse(mouse(
            MouseEventKind::Drag(MouseButton::Left),
            x,
            left_row_y(app, to),
        ));
        app.handle_mouse(mouse(
            MouseEventKind::Up(MouseButton::Left),
            x,
            left_row_y(app, to),
        ));
    }

    /// The terminal rows in the order the whole list holds them, every row
    /// included whatever a live query hides.
    fn list_terminal_order(app: &App) -> Vec<String> {
        app.list_drag_baseline()
            .into_iter()
            .filter_map(|row| match row {
                LeftRow::Terminal(id) => Some(id),
                LeftRow::Agent(_) | LeftRow::InactiveToggle => None,
            })
            .collect()
    }

    /// Three standalone terminals, rows of the agents list ahead of the agents
    /// (no terminal names an agent to follow yet), under the same synthetic
    /// one-row-per-item mouse layout: t1, t2, t3, s1, s2, s3, then the tail.
    fn terminal_drag_test_app() -> App {
        let mut app = drag_test_app();
        for id in ["t1", "t2", "t3"] {
            add_terminal(&mut app, id, dux_core::model::TerminalOwner::Standalone);
        }
        app
    }
    #[test]
    fn leaving_the_sidebar_entirely_promotes_the_gesture() {
        let mut app = drag_test_app();

        app.handle_mouse(mouse(
            MouseEventKind::Down(MouseButton::Left),
            app.mouse_layout.left_list.x,
            left_row_y(&app, 0),
        ));
        let center = app.mouse_layout.center;
        app.handle_mouse(mouse(
            MouseEventKind::Drag(MouseButton::Left),
            center.x + 2,
            center.y + 2,
        ));

        let drag = app.row_drag.as_ref().expect("gesture still live");
        assert!(
            drag.promoted,
            "the pointer left the row in a direction with no rows"
        );
        assert_eq!(drag.hover, None);
    }

    #[test]
    fn move_agent_up_reorders_switches_to_manual_and_follows_the_selection() {
        let mut app = test_app(default_bindings());
        let now = Utc::now();
        app.engine.sessions.clear();
        app.engine
            .sessions
            .push(filter_test_session("s1", "b1", "p1", now));
        app.engine
            .sessions
            .push(filter_test_session("s2", "b2", "p1", now));
        app.engine
            .sessions
            .push(filter_test_session("s3", "b3", "p1", now));
        app.engine.config.ui.agent_sort = "manual".to_string();
        app.rebuild_left_items();
        // Select the second agent (s2).
        app.selected_left = 1;
        assert_eq!(app.selected_session().map(|s| s.id.as_str()), Some("s2"));

        app.move_selected_agent(crate::app::reorder::MoveDir::Up);

        // s2 moved above s1; s3 unchanged.
        let order: Vec<&str> = app.engine.sessions.iter().map(|s| s.id.as_str()).collect();
        assert_eq!(order, vec!["s2", "s1", "s3"]);
        // Sorting switched to manual, and the selection follows the moved agent.
        assert_eq!(app.engine.config.ui.agent_sort, "manual");
        assert_eq!(app.selected_session().map(|s| s.id.as_str()), Some("s2"));
    }

    #[test]
    fn move_terminal_down_reorders_switches_to_manual_and_follows_the_selection() {
        let mut app = test_app(default_bindings());
        app.engine.config.ui.agent_sort = "active".to_string();
        for id in ["term-1", "term-2", "term-3"] {
            add_terminal(&mut app, id, dux_core::model::TerminalOwner::Standalone);
        }
        app.reselect_left_terminal("term-1");

        app.move_selected_terminal(crate::app::reorder::MoveDir::Down);

        let terminals: Vec<LeftRow> = app
            .left_rows
            .iter()
            .filter(|row| matches!(row, LeftRow::Terminal(_)))
            .cloned()
            .collect();
        assert_eq!(
            terminals,
            ["term-2", "term-1", "term-3"].map(|id| LeftRow::Terminal(id.to_string())),
        );
        assert_eq!(app.engine.config.ui.agent_sort, "manual");
        assert_eq!(app.selected_terminal_row().as_deref(), Some("term-1"));
    }

    #[test]
    fn move_terminal_refuses_without_a_terminal_row_selected() {
        let mut app = test_app(default_bindings());
        app.engine.config.ui.agent_sort = "active".to_string();
        add_terminal(
            &mut app,
            "term-1",
            dux_core::model::TerminalOwner::Standalone,
        );
        add_terminal(
            &mut app,
            "term-2",
            dux_core::model::TerminalOwner::Standalone,
        );
        app.reselect_left_session("session-1");

        app.move_selected_terminal(crate::app::reorder::MoveDir::Down);

        assert_eq!(app.engine.config.ui.agent_sort, "active", "nothing moved");
        assert!(
            app.status
                .text()
                .contains("Select a project or standalone terminal in the agents list"),
            "{}",
            app.status.text()
        );
    }

    /// Under the sort by activity a failed turn nobody has looked at floats with
    /// the working agents, on screen and in the order a drop is computed against;
    /// once looked at, or with the attention indicator off, it stays where it was.
    #[test]
    fn an_unseen_failure_floats_under_the_sort_by_activity() {
        use dux_core::engine::tab_status::TurnFailure;
        let order = |app: &App| -> Vec<String> {
            app.left_items()
                .iter()
                .filter_map(|item| match item {
                    crate::app::LeftItem::Session(i) => Some(app.engine.sessions[*i].id.clone()),
                    _ => None,
                })
                .collect()
        };
        let baseline = |app: &App| -> Vec<String> {
            app.list_drag_baseline()
                .into_iter()
                .filter_map(|row| match row {
                    LeftRow::Agent(id) => Some(id),
                    LeftRow::Terminal(_) | LeftRow::InactiveToggle => None,
                })
                .collect()
        };

        let mut app = drag_test_app();
        app.engine.config.ui.agent_sort = "active".to_string();
        report_a_failed_turn(&mut app, "s3-slot", TurnFailure::Unseen);
        app.rebuild_left_items();
        assert_eq!(order(&app), ["s3", "s1", "s2"]);
        assert_eq!(baseline(&app)[..3], ["s3", "s1", "s2"]);

        let mut app = drag_test_app();
        app.engine.config.ui.agent_sort = "active".to_string();
        report_a_failed_turn(&mut app, "s3-slot", TurnFailure::Seen);
        app.rebuild_left_items();
        assert_eq!(
            order(&app),
            ["s1", "s2", "s3"],
            "a failure looked at stays put"
        );
    }
}
