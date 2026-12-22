//! Reusable terminal UI components shared across modal dialogs and panes: each
//! submodule is a self-contained widget that knows nothing about [`super::App`].

pub(crate) mod button;
pub(crate) mod centered;
pub(crate) mod checkbox;
pub(crate) mod ellipsis;
pub(crate) mod focus_ring;
pub(crate) mod hint_bar;
pub(crate) mod modal;
pub(crate) mod name_chip;
pub(crate) mod pane_card;
pub(crate) mod picker_list;
pub(crate) mod scroll_marker;
pub(crate) mod scroll_view;
pub(crate) mod wrap_lines;

pub(crate) use button::{
    BUTTON_HEIGHT, Button, ButtonKind, ButtonPressedTarget, ButtonState, PressedButton, button_row,
    button_state_for, button_width_for, button_width_in, shared_button_width,
};
pub(crate) use centered::render_centered_lines;
pub(crate) use checkbox::{CheckMark, Checkbox, CheckboxState};
pub(crate) use focus_ring::{FocusStep, next_focus};
pub(crate) use hint_bar::{
    Hint, HintTone, fitted_hint_spans, hint_line, hint_line_after, modal_hint_line, pane_hint_line,
    pane_hint_line_after,
};
pub(crate) use modal::Modal;
pub(crate) use name_chip::{labelled_name, name_chip, name_chip_in, prose_lines, prose_spans};
pub(crate) use pane_card::{
    BUTTON_ROW_HEIGHT, CardBlockPlan, CardButton, CardContent, PaneCardBlock, plan_pane_card,
};
pub(crate) use picker_list::{PickerList, PickerListLayout, SelectionLook};
pub(crate) use scroll_marker::render_scroll_marker;
/// Re-exported for the tests that assert a marker never lands on a content cell.
#[cfg(test)]
pub(crate) use scroll_marker::{MARKER_GLYPHS, scroll_marker_rect};
/// Re-exported for the tests that check a surface wears the indicator color.
#[cfg(test)]
pub(crate) use scroll_view::scroll_indicator_color;
pub(crate) use scroll_view::{ScrollViewRender, render_scroll_indicator, render_scroll_view};
pub(crate) use wrap_lines::{wrap_indented_lines, wrap_styled_lines};
