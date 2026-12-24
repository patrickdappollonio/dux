//! The Confirm-family dialog: one frame and one button row for every modal the
//! registry declares [`super::modal::ModalFamily::Confirm`]. It is sized from its
//! content, a body too tall scrolls, and both buttons share one width.

use std::cell::Cell;

use ratatui::Frame;
use ratatui::crossterm::event::{KeyEvent, MouseEvent, MouseEventKind};
use ratatui::layout::Rect;
use ratatui::text::Line;

use super::components::ButtonState;
use super::components::next_focus;
use super::components::{
    BUTTON_HEIGHT, Button, ButtonKind, ButtonPressedTarget, ScrollViewRender, button_row,
    button_state_for, button_width_in, render_scroll_view, shared_button_width,
    wrap_indented_lines,
};
use super::kill_running::killed_runtime_message;
use super::modal::{ModalFamily, ModalKeyStep, modal_key_step, modal_spec};
use super::{
    App, ConfigReloadFailedFocus, ConfirmAnswer, ConfirmFocus, ConfirmNonDefaultBranchFocus,
    DeleteAgentFocus, DeleteWorktreeFocus, FolderOp, OverlayCheckboxId, PromptState,
    RecreateWorkingCopyFocus,
};
use crate::keybindings::{Action, BindingScope};
use crate::model::ChangedFile;
use crate::theme::FocusState;
use dux_core::ids::{SessionIdRef, TabId};
use dux_core::worker::{BranchWarningKind, CreateAgentRequest, NonDefaultBranchAction};

/// The width every Confirm dialog asks for, border included. Narrower only on
/// a narrower screen.
pub(crate) const CONFIRM_DIALOG_WIDTH: u16 = 60;

/// Rows one notch of the mouse wheel scrolls a Confirm body, as it scrolls the
/// welcome screen.
const WHEEL_ROWS: i32 = 3;

/// One of a Confirm dialog's two buttons.
#[derive(Clone, Copy, Debug)]
pub(crate) struct ConfirmButton<'a> {
    label: &'a str,
    kind: ButtonKind,
    target: ButtonPressedTarget,
    resting: ButtonState,
}

/// Whether a button can be pressed right now.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Availability {
    /// It can.
    Enabled,
    /// It is drawn disabled and does nothing.
    Disabled,
}

impl<'a> ConfirmButton<'a> {
    /// A button the dialog's focus is or is not on. Press feedback comes from
    /// the app's pressed-button state, keyed by `target`.
    pub(crate) fn new(
        label: &'a str,
        kind: ButtonKind,
        target: ButtonPressedTarget,
        focus: FocusState,
    ) -> Self {
        Self {
            label,
            kind,
            target,
            resting: match focus {
                FocusState::Focused => ButtonState::Focused,
                FocusState::Unfocused => ButtonState::Normal,
            },
        }
    }

    /// Draw the button disabled while it is not available, keeping its focus
    /// ring if the focus is on it.
    pub(crate) fn availability(mut self, availability: Availability) -> Self {
        if availability == Availability::Disabled {
            self.resting = if self.resting == ButtonState::Focused {
                ButtonState::DisabledFocused
            } else {
                ButtonState::Disabled
            };
        }
        self
    }
}

/// Everything a Confirm dialog says and offers.
pub(crate) struct ConfirmDialog<'a> {
    /// The ring's title. `'static` because it is also the key the body's
    /// scroll offset is kept under: a different dialog starts at the top.
    pub(crate) title: &'static str,
    /// The prose, unwrapped. The frame wraps it to its own width with the
    /// shared wrapper, so a name chip stays whole on one row.
    pub(crate) body: Vec<Line<'static>>,
    /// Rows of controls (checkboxes) between the body and the buttons: zero for
    /// none, one blank row above and below otherwise.
    pub(crate) controls_height: u16,
    /// The safe button, on the left.
    pub(crate) cancel: ConfirmButton<'a>,
    /// The button that acts, on the right.
    pub(crate) act: ConfirmButton<'a>,
    /// Labels the row stays wide enough for though neither button shows them, so
    /// a dialog that swaps a label with its state never moves the buttons.
    pub(crate) reserve_labels: &'a [&'a str],
}

/// Where a Confirm dialog put its parts, for the caller to paint its controls
/// into and to publish its button rects under its own layout variant.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct ConfirmLayout {
    /// The block reserved for the dialog's controls (no rows when it asked for
    /// none).
    pub(crate) controls: Rect,
    pub(crate) cancel: Rect,
    pub(crate) act: Rect,
}

/// Which Confirm dialog a body scroll belongs to: the prompt variant and the title
/// it paints, since two dialogs may share a title.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct ConfirmOwner {
    prompt: std::mem::Discriminant<PromptState>,
    title: &'static str,
}

impl ConfirmOwner {
    fn new(prompt: &PromptState, title: &'static str) -> Self {
        Self {
            prompt: std::mem::discriminant(prompt),
            title,
        }
    }
}

/// The open Confirm dialog's body scroll: the offset and the extent the last frame
/// painted, kept here rather than in each prompt.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) struct ConfirmBodyScroll {
    /// Which dialog the offset belongs to.
    owner: Option<ConfirmOwner>,
    offset: usize,
    viewport: ScrollViewRender,
    /// Whether the current frame painted a Confirm body. Read after the frame,
    /// it says whether the viewport describes a dialog that is on screen.
    painted: bool,
}

impl ConfirmBodyScroll {
    /// Start a frame: a dialog the previous frame did not paint is gone, and
    /// its offset goes with it.
    pub(crate) fn new_frame(cell: &Cell<Self>) {
        let mut state = cell.get();
        if !state.painted {
            state = Self::default();
        }
        state.painted = false;
        cell.set(state);
    }

    /// The offset to paint `owner`'s body from.
    fn offset_for(self, owner: ConfirmOwner) -> usize {
        if self.owner == Some(owner) {
            self.offset
        } else {
            0
        }
    }

    /// What `owner`'s body painted this frame.
    fn painted(owner: ConfirmOwner, viewport: ScrollViewRender) -> Self {
        Self {
            owner: Some(owner),
            offset: viewport.offset,
            viewport,
            painted: true,
        }
    }

    /// Whether a Confirm body on screen has rows out of view.
    fn scrollable(self) -> bool {
        self.painted && self.viewport.scrollable()
    }

    /// The offset moved by `delta` rows, clamped to the painted extent.
    fn scrolled_by(mut self, delta: i32) -> Self {
        let max = i64::try_from(self.viewport.max_offset()).unwrap_or(i64::MAX);
        let next =
            (i64::try_from(self.offset).unwrap_or(i64::MAX) + i64::from(delta)).clamp(0, max);
        self.offset = usize::try_from(next).unwrap_or(0);
        self
    }
}

/// The width inside a Confirm dialog's border ring on `screen`: the width its
/// body wraps to and its controls are measured at.
pub(crate) fn confirm_inner_width(screen: Rect) -> u16 {
    confirm_width(screen).saturating_sub(2)
}

fn confirm_width(screen: Rect) -> u16 {
    CONFIRM_DIALOG_WIDTH.min(screen.width.max(1))
}

/// Stack rows of the given heights down `area`, each as tall as it asked or what
/// is left; no two rows overlap and none reaches past `area`.
pub(crate) fn stack_rows<const N: usize>(area: Rect, heights: [u16; N]) -> [Rect; N] {
    let mut top = area.y;
    heights.map(|height| {
        let height = height.min(area.bottom().saturating_sub(top));
        let row = Rect::new(area.x, top, area.width, height);
        top = top.saturating_add(height);
        row
    })
}

/// `rect` clipped to `bounds`, or an empty rect at `bounds`' corner when none
/// of it is inside: a control nobody can see publishes nothing to click.
pub(crate) fn clip_to(rect: Rect, bounds: Rect) -> Rect {
    let clipped = rect.intersection(bounds);
    if clipped.is_empty() {
        Rect::new(bounds.x, bounds.y, 0, 0)
    } else {
        clipped
    }
}

impl App {
    /// Paint a Confirm dialog and return the block its controls go in, for the
    /// caller to paint them and publish the button rects.
    pub(crate) fn render_confirm_dialog(
        &self,
        frame: &mut Frame<'_>,
        dialog: &ConfirmDialog<'_>,
    ) -> ConfirmLayout {
        let screen = frame.area();
        let wrapped = wrap_indented_lines(&dialog.body, usize::from(confirm_inner_width(screen)));
        let total = u16::try_from(wrapped.len()).unwrap_or(u16::MAX);

        let controls_gap = u16::from(dialog.controls_height > 0);
        let below_body = controls_gap
            .saturating_add(dialog.controls_height)
            .saturating_add(1)
            .saturating_add(BUTTON_HEIGHT);
        // The controls and buttons keep their rows; the prose gets the rest and
        // scrolls when that is not all of it.
        let body_rows = total.min(
            screen
                .height
                .saturating_sub(below_body.saturating_add(2))
                .max(1),
        );
        let area = self.centered_modal_exact(
            confirm_width(screen),
            body_rows.saturating_add(below_body).saturating_add(2),
            screen,
        );
        let inner = self.open_modal_frame(frame, dialog.title, area).inner;

        let [body, _, controls, _, buttons] = stack_rows(
            inner,
            [
                body_rows,
                controls_gap,
                dialog.controls_height,
                1,
                BUTTON_HEIGHT,
            ],
        );

        let owner = ConfirmOwner::new(&self.prompt, dialog.title);
        let scroll = self.overlay_layout.confirm_scroll.get();
        let viewport = render_scroll_view(
            frame,
            area,
            body,
            wrapped,
            scroll.offset_for(owner),
            &self.theme,
        );
        self.overlay_layout
            .confirm_scroll
            .set(ConfirmBodyScroll::painted(owner, viewport));

        let [cancel, act] = self.render_confirm_buttons(
            frame,
            buttons,
            dialog.cancel,
            dialog.act,
            dialog.reserve_labels,
        );
        ConfirmLayout {
            controls,
            cancel,
            act,
        }
    }

    /// The button pair at the top of `area`: one shared width, one column wider for
    /// a label that cannot be centred in it, one gap apart and centred; returns the
    /// Cancel-side and act-side rects.
    pub(crate) fn render_confirm_buttons(
        &self,
        frame: &mut Frame<'_>,
        area: Rect,
        cancel: ConfirmButton<'_>,
        act: ConfirmButton<'_>,
        reserve_labels: &[&str],
    ) -> [Rect; 2] {
        let mut labels = vec![cancel.label, act.label];
        labels.extend_from_slice(reserve_labels);
        // Clipped to the row and the screen, so a click can never land on a cell
        // nobody can see.
        let bounds = area.intersection(frame.area());
        let shared = shared_button_width(&labels);
        let rects = button_row::<2>(
            area,
            [cancel.label, act.label].map(|label| button_width_in(shared, label)),
        )
        .map(|rect| clip_to(rect, bounds));
        for (button, rect) in [cancel, act].into_iter().zip(rects) {
            if rect.is_empty() {
                continue;
            }
            Button::new(button.label)
                .kind(button.kind)
                .state(button_state_for(
                    button.target,
                    self.pressed_button,
                    button.resting,
                ))
                .render(frame, rect, &self.theme);
        }
        rects
    }

    /// Apply `key` to the open Confirm dialog's body scroll, reporting whether it
    /// scrolled; only while the body has rows out of view, in the Help scope's keys.
    pub(crate) fn scroll_confirm_body_for(&mut self, key: &KeyEvent) -> bool {
        if !self.confirm_body_scrollable() {
            return false;
        }
        // The dialog's own keys win: only a key that means nothing to the dialog
        // scrolls it.
        if self.bindings.lookup(key, BindingScope::Dialog).is_some() {
            return false;
        }
        let Some(action) = self.bindings.lookup(key, BindingScope::Help) else {
            return false;
        };
        let visible = self.overlay_layout.confirm_scroll.get().viewport.viewport;
        let page = i32::try_from(visible.max(1)).unwrap_or(i32::MAX);
        let delta = match action {
            Action::MoveDown => 1,
            Action::MoveUp => -1,
            Action::ScrollPageDown => page,
            Action::ScrollPageUp => -page,
            Action::ScrollToBottom => i32::from(u16::MAX),
            Action::ScrollToTop => -i32::from(u16::MAX),
            _ => return false,
        };
        self.scroll_confirm_body(delta);
        true
    }

    /// The mouse wheel over an open Confirm dialog whose body scrolls. `None`
    /// for every other event, so it reaches the dialog's own routing.
    pub(crate) fn handle_confirm_body_wheel(&mut self, mouse: MouseEvent) -> Option<bool> {
        let delta = match mouse.kind {
            MouseEventKind::ScrollDown => WHEEL_ROWS,
            MouseEventKind::ScrollUp => -WHEEL_ROWS,
            _ => return None,
        };
        if !self.confirm_body_scrollable() {
            return None;
        }
        self.scroll_confirm_body(delta);
        Some(false)
    }

    /// Forget the body scroll once its dialog is no longer the open prompt; run at
    /// every input transition that can replace the prompt.
    pub(crate) fn forget_confirm_scroll_of_a_closed_dialog(&self) {
        let cell = &self.overlay_layout.confirm_scroll;
        let still_open = cell
            .get()
            .owner
            .is_some_and(|owner| owner.prompt == std::mem::discriminant(&self.prompt));
        if !still_open {
            cell.set(ConfirmBodyScroll::default());
        }
    }

    fn confirm_body_scrollable(&self) -> bool {
        modal_spec(&self.prompt).map(|spec| spec.family) == Some(ModalFamily::Confirm)
            && self.overlay_layout.confirm_scroll.get().scrollable()
    }

    fn scroll_confirm_body(&mut self, delta: i32) {
        let cell = &self.overlay_layout.confirm_scroll;
        cell.set(cell.get().scrolled_by(delta));
    }

    fn handle_confirm_delete_agent_prompt_key(&mut self, key: KeyEvent) -> Option<bool> {
        let PromptState::ConfirmDeleteAgent {
            focus,
            delete_worktree,
            delete_branch,
            delete_other_branches,
            offer,
            target,
            ..
        } = &mut self.prompt
        else {
            return None;
        };
        // A disabled box (git has not answered, or could not) is no stop.
        let branch_boxes = target.offers_branch_checkbox(if *delete_worktree {
            dux_core::engine::WorktreeOnDelete::Remove
        } else {
            dux_core::engine::WorktreeOnDelete::Keep
        });
        let ring = [
            (DeleteAgentFocus::Cancel, true),
            (DeleteAgentFocus::Delete, true),
            (
                DeleteAgentFocus::WorktreeCheckbox,
                target.offers_worktree_checkbox(),
            ),
            (
                DeleteAgentFocus::BranchCheckbox,
                branch_boxes && offer.current_answerable(),
            ),
            (
                DeleteAgentFocus::OtherBranchesCheckbox,
                branch_boxes && offer.others_answerable(),
            ),
            (
                DeleteAgentFocus::FolderCheckbox,
                target.offers_folder_checkbox(),
            ),
        ];
        let action = self.bindings.lookup(&key, BindingScope::Dialog);
        match modal_key_step(action, key, crate::app::modal::TextFieldFocus::Elsewhere) {
            ModalKeyStep::Close => self.prompt = PromptState::None,
            ModalKeyStep::MoveFocus(direction) => *focus = next_focus(&ring, *focus, direction),
            ModalKeyStep::Confirm | ModalKeyStep::ActivateFocus => match *focus {
                DeleteAgentFocus::WorktreeCheckbox => {
                    *delete_worktree = !*delete_worktree;
                    // Unticking the worktree takes the branch box away; focus stays on
                    // the worktree box, which this arm ran from, never an unpainted control.
                }
                DeleteAgentFocus::BranchCheckbox => {
                    *delete_branch = Some(!offer.current_ticked(*delete_branch));
                }
                DeleteAgentFocus::OtherBranchesCheckbox => {
                    *delete_other_branches = Some(!offer.others_ticked(*delete_other_branches));
                }
                DeleteAgentFocus::FolderCheckbox => toggle_folder_box(target),
                DeleteAgentFocus::Cancel => {
                    return Some(self.resolve_confirm_delete_agent(ConfirmAnswer::Cancel));
                }
                DeleteAgentFocus::Delete => {
                    return Some(self.resolve_confirm_delete_agent(ConfirmAnswer::Confirm));
                }
            },
            ModalKeyStep::FallThroughToField => {}
        }
        Some(false)
    }

    fn handle_confirm_delete_terminal_prompt_key(&mut self, key: KeyEvent) -> Option<bool> {
        let PromptState::ConfirmDeleteTerminal { focus, .. } = &mut self.prompt else {
            return None;
        };
        let answer = focus.answer();
        let action = self.bindings.lookup(&key, BindingScope::Dialog);
        match modal_key_step(action, key, crate::app::modal::TextFieldFocus::Elsewhere) {
            ModalKeyStep::Close => self.prompt = PromptState::None,
            ModalKeyStep::MoveFocus(_) => *focus = focus.toggled(),
            ModalKeyStep::Confirm | ModalKeyStep::ActivateFocus => {
                return Some(self.resolve_confirm_delete_terminal(answer));
            }
            ModalKeyStep::FallThroughToField => {}
        }
        Some(false)
    }

    fn handle_confirm_close_tab_prompt_key(&mut self, key: KeyEvent) -> Option<bool> {
        let PromptState::ConfirmCloseTab { focus, .. } = &mut self.prompt else {
            return None;
        };
        let answer = focus.answer();
        let action = self.bindings.lookup(&key, BindingScope::Dialog);
        match modal_key_step(action, key, crate::app::modal::TextFieldFocus::Elsewhere) {
            ModalKeyStep::Close => self.prompt = PromptState::None,
            ModalKeyStep::MoveFocus(_) => *focus = focus.toggled(),
            ModalKeyStep::Confirm | ModalKeyStep::ActivateFocus => {
                return Some(self.resolve_confirm_close_tab(answer));
            }
            ModalKeyStep::FallThroughToField => {}
        }
        Some(false)
    }

    fn handle_confirm_stop_tab_prompt_key(&mut self, key: KeyEvent) -> Option<bool> {
        let PromptState::ConfirmStopTab { focus, .. } = &mut self.prompt else {
            return None;
        };
        let answer = focus.answer();
        let action = self.bindings.lookup(&key, BindingScope::Dialog);
        match modal_key_step(action, key, crate::app::modal::TextFieldFocus::Elsewhere) {
            ModalKeyStep::Close => self.prompt = PromptState::None,
            ModalKeyStep::MoveFocus(_) => *focus = focus.toggled(),
            ModalKeyStep::Confirm | ModalKeyStep::ActivateFocus => {
                return Some(self.resolve_confirm_stop_tab(answer));
            }
            ModalKeyStep::FallThroughToField => {}
        }
        Some(false)
    }

    fn handle_confirm_detach_agent_prompt_key(&mut self, key: KeyEvent) -> Option<bool> {
        let PromptState::ConfirmDetachAgent { focus, .. } = &mut self.prompt else {
            return None;
        };
        let answer = focus.answer();
        let action = self.bindings.lookup(&key, BindingScope::Dialog);
        match modal_key_step(action, key, crate::app::modal::TextFieldFocus::Elsewhere) {
            ModalKeyStep::Close => self.prompt = PromptState::None,
            ModalKeyStep::MoveFocus(_) => *focus = focus.toggled(),
            ModalKeyStep::Confirm | ModalKeyStep::ActivateFocus => {
                return Some(self.resolve_confirm_detach_agent(answer));
            }
            ModalKeyStep::FallThroughToField => {}
        }
        Some(false)
    }

    fn handle_confirm_recreate_working_copy_prompt_key(&mut self, key: KeyEvent) -> Option<bool> {
        let PromptState::ConfirmRecreateWorkingCopy {
            focus,
            restart_offer,
            restart_tabs,
            ..
        } = &mut self.prompt
        else {
            return None;
        };
        let ring = [
            (RecreateWorkingCopyFocus::Cancel, true),
            (RecreateWorkingCopyFocus::Recreate, true),
            (
                RecreateWorkingCopyFocus::RestartCheckbox,
                !restart_offer.is_empty(),
            ),
        ];
        let action = self.bindings.lookup(&key, BindingScope::Dialog);
        match modal_key_step(action, key, crate::app::modal::TextFieldFocus::Elsewhere) {
            ModalKeyStep::Close => self.prompt = PromptState::None,
            ModalKeyStep::MoveFocus(direction) => *focus = next_focus(&ring, *focus, direction),
            ModalKeyStep::Confirm | ModalKeyStep::ActivateFocus => match *focus {
                RecreateWorkingCopyFocus::RestartCheckbox => *restart_tabs = !*restart_tabs,
                RecreateWorkingCopyFocus::Cancel => {
                    return Some(self.resolve_confirm_recreate_working_copy(ConfirmAnswer::Cancel));
                }
                RecreateWorkingCopyFocus::Recreate => {
                    return Some(
                        self.resolve_confirm_recreate_working_copy(ConfirmAnswer::Confirm),
                    );
                }
            },
            ModalKeyStep::FallThroughToField => {}
        }
        Some(false)
    }

    fn handle_confirm_checkout_default_branch_prompt_key(&mut self, key: KeyEvent) -> Option<bool> {
        let PromptState::ConfirmCheckoutDefaultBranch { focus, .. } = &mut self.prompt else {
            return None;
        };
        let answer = focus.answer();
        let action = self.bindings.lookup(&key, BindingScope::Dialog);
        match modal_key_step(action, key, crate::app::modal::TextFieldFocus::Elsewhere) {
            // Escape is a cancel, and a cancel says so.
            ModalKeyStep::Close => {
                return Some(self.resolve_confirm_checkout_default_branch(ConfirmAnswer::Cancel));
            }
            ModalKeyStep::MoveFocus(_) => *focus = focus.toggled(),
            ModalKeyStep::Confirm | ModalKeyStep::ActivateFocus => {
                return Some(self.resolve_confirm_checkout_default_branch(answer));
            }
            ModalKeyStep::FallThroughToField => {}
        }
        Some(false)
    }

    fn handle_confirm_delete_project_prompt_key(&mut self, key: KeyEvent) -> Option<bool> {
        let PromptState::ConfirmDeleteProject { focus, .. } = &mut self.prompt else {
            return None;
        };
        let answer = focus.answer();
        let action = self.bindings.lookup(&key, BindingScope::Dialog);
        match modal_key_step(action, key, crate::app::modal::TextFieldFocus::Elsewhere) {
            // Escape is a cancel, and a cancel says so.
            ModalKeyStep::Close => {
                return Some(self.resolve_confirm_delete_project(ConfirmAnswer::Cancel));
            }
            ModalKeyStep::MoveFocus(_) => *focus = focus.toggled(),
            ModalKeyStep::Confirm | ModalKeyStep::ActivateFocus => {
                return Some(self.resolve_confirm_delete_project(answer));
            }
            ModalKeyStep::FallThroughToField => {}
        }
        Some(false)
    }

    fn handle_confirm_remove_project_prompt_key(&mut self, key: KeyEvent) -> Option<bool> {
        let PromptState::ConfirmRemoveProject { focus, .. } = &mut self.prompt else {
            return None;
        };
        let answer = focus.answer();
        let action = self.bindings.lookup(&key, BindingScope::Dialog);
        match modal_key_step(action, key, crate::app::modal::TextFieldFocus::Elsewhere) {
            // Escape is a cancel, and a cancel says so.
            ModalKeyStep::Close => {
                return Some(self.resolve_confirm_remove_project(ConfirmAnswer::Cancel));
            }
            ModalKeyStep::MoveFocus(_) => *focus = focus.toggled(),
            ModalKeyStep::Confirm | ModalKeyStep::ActivateFocus => {
                return Some(self.resolve_confirm_remove_project(answer));
            }
            ModalKeyStep::FallThroughToField => {}
        }
        Some(false)
    }

    fn handle_confirm_quit_prompt_key(&mut self, key: KeyEvent) -> Option<bool> {
        let PromptState::ConfirmQuit { focus, .. } = &mut self.prompt else {
            return None;
        };
        let answer = focus.answer();
        let action = self.bindings.lookup(&key, BindingScope::Dialog);
        match modal_key_step(action, key, crate::app::modal::TextFieldFocus::Elsewhere) {
            ModalKeyStep::Close => self.prompt = PromptState::None,
            ModalKeyStep::MoveFocus(_) => *focus = focus.toggled(),
            ModalKeyStep::Confirm | ModalKeyStep::ActivateFocus => {
                return Some(self.resolve_confirm_quit(answer));
            }
            ModalKeyStep::FallThroughToField => {}
        }
        Some(false)
    }

    fn handle_confirm_discard_file_prompt_key(&mut self, key: KeyEvent) -> Option<bool> {
        let PromptState::ConfirmDiscardFile { focus, .. } = &mut self.prompt else {
            return None;
        };
        let answer = focus.answer();
        let action = self.bindings.lookup(&key, BindingScope::Dialog);
        match modal_key_step(action, key, crate::app::modal::TextFieldFocus::Elsewhere) {
            ModalKeyStep::Close => self.prompt = PromptState::None,
            ModalKeyStep::MoveFocus(_) => *focus = focus.toggled(),
            ModalKeyStep::Confirm | ModalKeyStep::ActivateFocus => {
                return Some(self.resolve_confirm_discard_file(answer));
            }
            ModalKeyStep::FallThroughToField => {}
        }
        Some(false)
    }

    fn handle_confirm_initial_commit_prompt_key(&mut self, key: KeyEvent) -> Option<bool> {
        let PromptState::ConfirmCreateInitialCommit { focus, .. } = &mut self.prompt else {
            return None;
        };
        let answer = focus.answer();
        let action = self.bindings.lookup(&key, BindingScope::Dialog);
        match modal_key_step(action, key, crate::app::modal::TextFieldFocus::Elsewhere) {
            ModalKeyStep::Close => {
                self.resolve_confirm_create_initial_commit(ConfirmAnswer::Cancel);
            }
            ModalKeyStep::MoveFocus(_) => *focus = focus.toggled(),
            ModalKeyStep::Confirm | ModalKeyStep::ActivateFocus => {
                self.resolve_confirm_create_initial_commit(answer);
            }
            ModalKeyStep::FallThroughToField => {}
        }
        Some(false)
    }

    fn handle_confirm_init_repo_prompt_key(&mut self, key: KeyEvent) -> Option<bool> {
        let PromptState::ConfirmInitRepo { focus, .. } = &mut self.prompt else {
            return None;
        };
        let answer = focus.answer();
        let action = self.bindings.lookup(&key, BindingScope::Dialog);
        match modal_key_step(action, key, crate::app::modal::TextFieldFocus::Elsewhere) {
            ModalKeyStep::Close => {
                self.resolve_confirm_init_repo(ConfirmAnswer::Cancel);
            }
            ModalKeyStep::MoveFocus(_) => *focus = focus.toggled(),
            ModalKeyStep::Confirm | ModalKeyStep::ActivateFocus => {
                self.resolve_confirm_init_repo(answer);
            }
            ModalKeyStep::FallThroughToField => {}
        }
        Some(false)
    }

    fn handle_confirm_non_default_branch_prompt_key(&mut self, key: KeyEvent) -> Option<bool> {
        let PromptState::ConfirmNonDefaultBranch {
            focus,
            kind,
            checkout_default,
            ..
        } = &mut self.prompt
        else {
            return None;
        };
        let has_checkbox = matches!(kind, BranchWarningKind::Known { .. });
        let action = self.bindings.lookup(&key, BindingScope::Dialog);
        match modal_key_step(action, key, crate::app::modal::TextFieldFocus::Elsewhere) {
            ModalKeyStep::Close => self.prompt = PromptState::None,
            ModalKeyStep::MoveFocus(direction) => {
                *focus = next_focus(
                    &[
                        (ConfirmNonDefaultBranchFocus::Cancel, true),
                        (ConfirmNonDefaultBranchFocus::Add, true),
                        (ConfirmNonDefaultBranchFocus::Checkbox, has_checkbox),
                    ],
                    *focus,
                    direction,
                );
            }
            ModalKeyStep::Confirm | ModalKeyStep::ActivateFocus => match *focus {
                ConfirmNonDefaultBranchFocus::Checkbox => {
                    *checkout_default = !*checkout_default;
                }
                ConfirmNonDefaultBranchFocus::Cancel => self.prompt = PromptState::None,
                ConfirmNonDefaultBranchFocus::Add => {
                    return Some(self.resolve_confirm_non_default_branch());
                }
            },
            ModalKeyStep::FallThroughToField => {}
        }
        Some(false)
    }

    fn handle_confirm_use_existing_branch_prompt_key(&mut self, key: KeyEvent) -> Option<bool> {
        let PromptState::ConfirmUseExistingBranch { focus, .. } = &mut self.prompt else {
            return None;
        };
        let answer = focus.answer();
        let action = self.bindings.lookup(&key, BindingScope::Dialog);
        match modal_key_step(action, key, crate::app::modal::TextFieldFocus::Elsewhere) {
            ModalKeyStep::Close => self.prompt = PromptState::None,
            ModalKeyStep::MoveFocus(_) => *focus = focus.toggled(),
            ModalKeyStep::Confirm | ModalKeyStep::ActivateFocus => {
                return Some(self.resolve_confirm_use_existing_branch(answer));
            }
            ModalKeyStep::FallThroughToField => {}
        }
        Some(false)
    }

    fn handle_confirm_delete_worktree_prompt_key(&mut self, key: KeyEvent) -> Option<bool> {
        let PromptState::ConfirmDeleteWorktree(prompt) = &mut self.prompt else {
            return None;
        };
        let ring = [
            (DeleteWorktreeFocus::Cancel, true),
            (DeleteWorktreeFocus::Delete, true),
            (DeleteWorktreeFocus::Checkbox, prompt.has_branch_checkbox()),
        ];
        let action = self.bindings.lookup(&key, BindingScope::Dialog);
        match modal_key_step(action, key, crate::app::modal::TextFieldFocus::Elsewhere) {
            ModalKeyStep::Close => {
                let previous = prompt.previous.clone();
                self.prompt = PromptState::ManageWorktrees(previous);
            }
            ModalKeyStep::MoveFocus(direction) => {
                prompt.focus = next_focus(&ring, prompt.focus, direction);
            }
            ModalKeyStep::Confirm | ModalKeyStep::ActivateFocus => match prompt.focus {
                DeleteWorktreeFocus::Checkbox => {
                    prompt.delete_branch = !prompt.delete_branch;
                }
                DeleteWorktreeFocus::Cancel => {
                    return Some(self.resolve_confirm_delete_worktree(ConfirmAnswer::Cancel));
                }
                DeleteWorktreeFocus::Delete => {
                    return Some(self.resolve_confirm_delete_worktree(ConfirmAnswer::Confirm));
                }
            },
            ModalKeyStep::FallThroughToField => {}
        }
        Some(false)
    }

    fn handle_confirm_delete_leftover_folder_prompt_key(&mut self, key: KeyEvent) -> Option<bool> {
        let PromptState::ConfirmDeleteLeftoverFolder(prompt) = &mut self.prompt else {
            return None;
        };
        let ring = [
            (DeleteWorktreeFocus::Cancel, true),
            (DeleteWorktreeFocus::Delete, true),
            (DeleteWorktreeFocus::Checkbox, prompt.has_branch_checkbox()),
        ];
        let action = self.bindings.lookup(&key, BindingScope::Dialog);
        match modal_key_step(action, key, crate::app::modal::TextFieldFocus::Elsewhere) {
            ModalKeyStep::Close => {
                return Some(self.resolve_confirm_delete_leftover_folder(ConfirmAnswer::Cancel));
            }
            ModalKeyStep::MoveFocus(direction) => {
                prompt.focus = next_focus(&ring, prompt.focus, direction);
            }
            ModalKeyStep::Confirm | ModalKeyStep::ActivateFocus => match prompt.focus {
                DeleteWorktreeFocus::Checkbox => {
                    prompt.delete_branches = !prompt.delete_branches;
                }
                DeleteWorktreeFocus::Cancel => {
                    return Some(
                        self.resolve_confirm_delete_leftover_folder(ConfirmAnswer::Cancel),
                    );
                }
                DeleteWorktreeFocus::Delete => {
                    return Some(
                        self.resolve_confirm_delete_leftover_folder(ConfirmAnswer::Confirm),
                    );
                }
            },
            ModalKeyStep::FallThroughToField => {}
        }
        Some(false)
    }

    pub(super) fn handle_confirmation_prompt_key(&mut self, key: KeyEvent) -> Option<bool> {
        if let Some(exit) = self.handle_confirm_delete_worktree_prompt_key(key) {
            return Some(exit);
        }
        if let Some(exit) = self.handle_confirm_delete_leftover_folder_prompt_key(key) {
            return Some(exit);
        }
        if let Some(exit) = self.handle_confirm_change_base_branch_prompt_key(key) {
            return Some(exit);
        }
        if let Some(exit) = self.handle_confirm_kill_running_prompt_key(key) {
            return Some(exit);
        }
        if let Some(exit) = self.handle_stop_programs_prompt_key(key) {
            return Some(exit);
        }
        if let Some(exit) = self.handle_confirm_delete_agent_prompt_key(key) {
            return Some(exit);
        }
        if let Some(exit) = self.handle_confirm_delete_terminal_prompt_key(key) {
            return Some(exit);
        }
        if let Some(exit) = self.handle_confirm_close_tab_prompt_key(key) {
            return Some(exit);
        }
        if let Some(exit) = self.handle_confirm_stop_tab_prompt_key(key) {
            return Some(exit);
        }
        if let Some(exit) = self.handle_confirm_detach_agent_prompt_key(key) {
            return Some(exit);
        }
        if let Some(exit) = self.handle_confirm_recreate_working_copy_prompt_key(key) {
            return Some(exit);
        }
        if let Some(exit) = self.handle_confirm_checkout_default_branch_prompt_key(key) {
            return Some(exit);
        }
        if let Some(exit) = self.handle_confirm_delete_project_prompt_key(key) {
            return Some(exit);
        }
        if let Some(exit) = self.handle_confirm_remove_project_prompt_key(key) {
            return Some(exit);
        }
        if let Some(exit) = self.handle_confirm_quit_prompt_key(key) {
            return Some(exit);
        }
        if let Some(exit) = self.handle_confirm_discard_file_prompt_key(key) {
            return Some(exit);
        }
        if let Some(exit) = self.handle_confirm_initial_commit_prompt_key(key) {
            return Some(exit);
        }
        if let Some(exit) = self.handle_confirm_init_repo_prompt_key(key) {
            return Some(exit);
        }
        if let Some(exit) = self.handle_confirm_non_default_branch_prompt_key(key) {
            return Some(exit);
        }
        self.handle_confirm_use_existing_branch_prompt_key(key)
    }

    pub(super) fn resolve_confirm_delete_agent(&mut self, answer: ConfirmAnswer) -> bool {
        let (session_id, delete_worktree, branch_answers, folder_answer) = match &self.prompt {
            PromptState::ConfirmDeleteAgent {
                session_id,
                delete_worktree,
                delete_branch,
                delete_other_branches,
                offer,
                target,
                ..
            } => (
                session_id.clone(),
                *delete_worktree,
                target.branch_answers(
                    if *delete_worktree {
                        dux_core::engine::WorktreeOnDelete::Remove
                    } else {
                        dux_core::engine::WorktreeOnDelete::Keep
                    },
                    offer,
                    *delete_branch,
                    *delete_other_branches,
                ),
                target.folder_answer(),
            ),
            _ => return false,
        };
        let asked = std::mem::replace(&mut self.prompt, PromptState::None);
        if answer == ConfirmAnswer::Confirm {
            // Git work runs on a worker so the UI stays responsive; errors
            // arrive as `WorkerEvent::WorktreeRemoveCompleted`.
            let refused = self.guarded_by(&asked, |app| {
                app.begin_delete_session_with_folder(
                    &session_id,
                    if delete_worktree {
                        dux_core::engine::WorktreeOnDelete::Remove
                    } else {
                        dux_core::engine::WorktreeOnDelete::Keep
                    },
                    branch_answers,
                    folder_answer,
                )
            });
            if let Some(refused) = refused {
                self.reopen_naming_attached(asked, refused);
            }
        }
        false
    }

    pub(super) fn resolve_confirm_delete_terminal(&mut self, answer: ConfirmAnswer) -> bool {
        // A whole-row dialog whose row changed since the last tick does
        // nothing, rather than something other than what it said.
        let went = self.dialog_target_went();
        let (terminal_id, whole_row, on_closing) = match &self.prompt {
            PromptState::ConfirmDeleteTerminal {
                terminal_id,
                whole_row,
                on_closing,
                ..
            } => (terminal_id.clone(), whole_row.clone(), *on_closing),
            _ => return false,
        };
        let asked = std::mem::replace(&mut self.prompt, PromptState::None);
        if answer == ConfirmAnswer::Confirm
            && !(went && whole_row.is_some())
            && let Some(refused) = self.guarded_by(&asked, |app| match (&whole_row, on_closing) {
                (Some(row), _) => app.do_delete_terminal_row(row),
                (None, dux_core::engine::OnClosing::Leave) => app.do_delete_terminal(&terminal_id),
                (None, dux_core::engine::OnClosing::ForceStop) => {
                    app.do_force_stop_terminal(&terminal_id)
                }
            })
        {
            self.reopen_naming_attached(asked, refused);
        }
        false
    }

    /// Answer the detach confirmation: the engine asks every live tab to shut
    /// down and the row goes Detached at once, retired by the reaper's outcome.
    pub(super) fn resolve_confirm_detach_agent(&mut self, answer: ConfirmAnswer) -> bool {
        let session_id = match &self.prompt {
            PromptState::ConfirmDetachAgent { session_id, .. } => session_id.clone(),
            _ => return false,
        };
        let asked = std::mem::replace(&mut self.prompt, PromptState::None);
        if answer == ConfirmAnswer::Cancel || self.refuse_row_change_of(&session_id) {
            return false;
        }
        if let Err(in_the_way) = self
            .engine
            .check_admission(&self.engine.agent_admission(&session_id))
        {
            self.set_error(self.engine.terminal_refusal(&in_the_way));
            return false;
        }
        let scope = self.engine.agent_scope(&session_id);
        let reservation = match self.guarded_by(&asked, |app| app.engine.reserve_destruction(scope))
        {
            Ok(reservation) => reservation,
            Err(refused) => {
                self.reopen_naming_attached(asked, refused);
                return false;
            }
        };
        let Some(detach) = self.row_begin_detach(&session_id) else {
            return false;
        };
        // The agent shuts down after this returns; nobody attaches to it until
        // the stop's final lands.
        if let Some(key) = self.show_detach_outcome(detach) {
            reservation.until_final(&key);
        }
        false
    }

    /// Say what a stop of an agent did, answering the key of the stop still
    /// under way, when there is one.
    pub(super) fn show_detach_outcome(
        &mut self,
        detach: dux_core::engine::DetachSessionOutcome,
    ) -> Option<String> {
        match detach {
            // The row went between opening the dialog and answering it.
            dux_core::engine::DetachSessionOutcome::UnknownSession => {
                self.set_warning("That agent is gone, so there was nothing to detach.");
                None
            }
            // Nothing of it runs. Loud: the row looks the same either way.
            dux_core::engine::DetachSessionOutcome::NotRunning { label } => {
                self.set_warning(dux_core::engine::detach_not_running_message(&label));
                None
            }
            dux_core::engine::DetachSessionOutcome::StoppedBeforeStart { label } => {
                self.set_info(dux_core::engine::detach_stopped_before_start_message(
                    &label,
                ));
                self.rebuild_left_items();
                None
            }
            dux_core::engine::DetachSessionOutcome::Started { key, busy, .. } => {
                self.status.set(
                    std::time::Instant::now(),
                    Some(key.clone()),
                    dux_core::statusline::StatusTone::Busy,
                    busy,
                );
                self.rebuild_left_items();
                Some(key)
            }
        }
    }

    /// Put the agent's working copy back where it was; a ticked restart reserves
    /// its tabs through the attachment guard like any stop.
    pub(super) fn resolve_confirm_recreate_working_copy(&mut self, answer: ConfirmAnswer) -> bool {
        let (session_id, restart_tabs) = match &self.prompt {
            PromptState::ConfirmRecreateWorkingCopy {
                session_id,
                restart_offer,
                restart_tabs,
                ..
            } => (
                session_id.clone(),
                *restart_tabs && !restart_offer.is_empty(),
            ),
            _ => return false,
        };
        let asked = std::mem::replace(&mut self.prompt, PromptState::None);
        if answer == ConfirmAnswer::Cancel || self.refuse_row_change_of(&session_id) {
            return false;
        }
        let reservation = if restart_tabs {
            let scope = self.engine.recreate_restart_scope(&session_id);
            match self.guarded_by(&asked, |app| app.engine.reserve_destruction(scope)) {
                Ok(reservation) => Some(reservation),
                Err(refused) => {
                    self.reopen_naming_attached(asked, refused);
                    return false;
                }
            }
        } else {
            None
        };
        let Some(begun) = self.row_begin_recreate(
            &session_id,
            if restart_tabs {
                dux_core::engine::TabsAfterRecreate::Restart
            } else {
                dux_core::engine::TabsAfterRecreate::Leave
            },
        ) else {
            return false;
        };
        match begun {
            Ok(reaction) => {
                // The tabs stop only once the checkout lands, under the same
                // key, so nobody attaches to them until its final.
                if let (Some(reservation), dux_core::engine::EventReaction::Status(status)) =
                    (reservation, &reaction)
                    && let Some(key) = &status.key
                {
                    reservation.until_final(key);
                }
                self.apply_reaction(reaction);
            }
            Err(err) => self.set_engine_error(&err),
        }
        false
    }

    /// Answer the checkout confirmation against the project as it is now;
    /// cancelling says so, since a silent close reads as a checkout that did nothing.
    pub(super) fn resolve_confirm_checkout_default_branch(
        &mut self,
        answer: ConfirmAnswer,
    ) -> bool {
        let (project_id, project_name, return_to) = match &self.prompt {
            PromptState::ConfirmCheckoutDefaultBranch {
                project_id,
                project_name,
                return_to,
                ..
            } => (project_id.clone(), project_name.clone(), return_to.clone()),
            _ => return false,
        };
        self.prompt = PromptState::None;
        let project = self
            .engine
            .projects
            .iter()
            .find(|p| p.id == project_id)
            .cloned();
        if answer == ConfirmAnswer::Cancel {
            match &project {
                Some(project) => {
                    self.set_info(dux_core::engine::checkout_default_branch_cancelled_message(
                        &project.name,
                        project.leading_branch.as_deref(),
                    ));
                }
                None => self.set_info(
                    dux_core::engine::checkout_default_branch_cancelled_project_gone_message(
                        &project_name,
                    ),
                ),
            }
            self.return_to_project_actions(return_to);
            return false;
        }
        let Some(project) = project else {
            self.set_warning(
                dux_core::engine::checkout_default_branch_project_gone_message(&project_name),
            );
            return false;
        };
        self.dispatch_checkout_project_default_branch(project);
        false
    }

    /// Answer the delete-project confirmation against the project as it is now;
    /// cancelling deletes nothing and says so.
    pub(crate) fn resolve_confirm_delete_project(&mut self, answer: ConfirmAnswer) -> bool {
        let (project_id, project_name, painted, return_to) = match &self.prompt {
            PromptState::ConfirmDeleteProject {
                project_id,
                project_name,
                agent_count,
                return_to,
                ..
            } => (
                project_id.clone(),
                project_name.clone(),
                *agent_count,
                return_to.clone(),
            ),
            _ => return false,
        };
        if answer == ConfirmAnswer::Confirm
            && self.ask_again_if_project_grew(
                &project_id,
                &project_name,
                painted,
                dux_core::project_prose::ProjectGoneVerb::Delete,
            )
        {
            return false;
        }
        if answer == ConfirmAnswer::Confirm && !self.project_delete_answered(&project_id) {
            return false;
        }
        let asked = std::mem::replace(&mut self.prompt, PromptState::None);
        if answer == ConfirmAnswer::Cancel {
            self.set_info(dux_core::project_prose::delete_project_cancelled_message(
                &project_name,
                self.project_agent_count(&project_id),
            ));
            self.return_to_project_actions(return_to);
            return false;
        }
        let Some(project) = self
            .engine
            .projects
            .iter()
            .find(|p| p.id == project_id)
            .cloned()
        else {
            self.set_warning(dux_core::project_prose::project_gone_message(
                &project_name,
                dux_core::project_prose::ProjectGoneVerb::Delete,
            ));
            return false;
        };
        let outcome = self.guarded_by(&asked, |app| app.run_delete_project(&project));
        self.settle_guarded(asked, outcome);
        false
    }

    /// Whether git has said what a delete of `project_id` removes, which a
    /// confirm waits for: while it is still asked, the confirm is refused and
    /// says so; once the look failed, the confirm asks git again instead.
    fn project_delete_answered(&mut self, project_id: &str) -> bool {
        if self.project_delete_look(project_id).is_some() {
            return true;
        }
        let failed = self.project_delete_failure(project_id).is_some();
        let project = self
            .engine
            .projects
            .iter()
            .find(|project| project.id == project_id)
            .cloned();
        match project {
            Some(project) if failed => self.ask_git_about_project_worktrees(&project),
            // A project gone from under the dialog is said so by the confirm.
            None => return true,
            Some(_) => {
                self.set_warning(dux_core::project_prose::delete_project_still_asking_prose());
            }
        }
        self.mark_frame_dirty();
        false
    }

    /// Ask again when the project now holds more agents than the dialog painted,
    /// since the confirm was consent to a smaller cascade; returns whether it did.
    fn ask_again_if_project_grew(
        &mut self,
        project_id: &str,
        project_name: &str,
        painted: usize,
        verb: dux_core::project_prose::ProjectGoneVerb,
    ) -> bool {
        let live = self.project_agent_count(project_id);
        if live <= painted {
            return false;
        }
        match &mut self.prompt {
            PromptState::ConfirmDeleteProject { focus, .. }
            | PromptState::ConfirmRemoveProject { focus, .. } => *focus = ConfirmFocus::Cancel,
            _ => {}
        }
        self.set_warning(dux_core::project_prose::project_gained_agents_message(
            project_name,
            live,
            verb,
        ));
        true
    }

    /// Answer the remove-project confirmation after re-reading the target;
    /// cancelling removes nothing and says so.
    pub(crate) fn resolve_confirm_remove_project(&mut self, answer: ConfirmAnswer) -> bool {
        let (project_id, project_name, orphaned, painted, return_to) = match &self.prompt {
            PromptState::ConfirmRemoveProject {
                project_id,
                project_name,
                orphaned,
                agent_count,
                return_to,
                ..
            } => (
                project_id.clone(),
                project_name.clone(),
                *orphaned,
                *agent_count,
                return_to.clone(),
            ),
            _ => return false,
        };
        // A real project's removal needs no re-ask: `run_remove_project` refuses
        // one that has gained any agent at all.
        if answer == ConfirmAnswer::Confirm
            && orphaned
            && self.ask_again_if_project_grew(
                &project_id,
                &project_name,
                painted,
                dux_core::project_prose::ProjectGoneVerb::Remove,
            )
        {
            return false;
        }
        let asked = std::mem::replace(&mut self.prompt, PromptState::None);
        if answer == ConfirmAnswer::Cancel {
            self.set_info(dux_core::project_prose::remove_project_cancelled_message(
                &project_name,
            ));
            self.return_to_project_actions(return_to);
            return false;
        }
        let gone = dux_core::project_prose::project_gone_message(
            &project_name,
            dux_core::project_prose::ProjectGoneVerb::Remove,
        );
        let outcome = if orphaned {
            if self.project_agent_count(&project_id) == 0 {
                self.set_warning(gone);
                return false;
            }
            self.guarded_by(&asked, |app| {
                app.run_remove_orphaned_project(project_id, project_name)
            })
        } else {
            let Some(project) = self
                .engine
                .projects
                .iter()
                .find(|p| p.id == project_id)
                .cloned()
            else {
                self.set_warning(gone);
                return false;
            };
            self.guarded_by(&asked, |app| app.run_remove_project(&project))
        };
        self.settle_guarded(asked, outcome);
        false
    }

    /// Stop the tab the dialog named through the engine command the browser and
    /// the command line send, so its guards and its sentence are theirs.
    pub(super) fn resolve_confirm_stop_tab(&mut self, answer: ConfirmAnswer) -> bool {
        let (session_id, tab_id) = match &self.prompt {
            PromptState::ConfirmStopTab {
                session_id, tab_id, ..
            } => (session_id.clone(), tab_id.clone()),
            _ => return false,
        };
        let asked = std::mem::replace(&mut self.prompt, PromptState::None);
        if answer == ConfirmAnswer::Cancel {
            return false;
        }
        let Some(stopped) = self.guarded_by(&asked, |app| app.row_stop_tab(&session_id, &tab_id))
        else {
            return false;
        };
        match stopped {
            Ok(outcome) => {
                self.engine.sync_has_active_processes();
                self.rebuild_left_items();
                if let Some(status) = outcome.status {
                    self.set_info(dux_core::status_text::StatusText::from_parts(
                        status.message,
                        status.segments,
                    ));
                }
            }
            Err(error) => match super::attachment_presence::attached_refusal(error) {
                Ok(refused) => self.reopen_naming_attached(asked, refused),
                Err(error) => self.set_error(error.to_string()),
            },
        }
        false
    }

    pub(super) fn resolve_confirm_close_tab(&mut self, answer: ConfirmAnswer) -> bool {
        let (session_id, tab_id, on_closing) = match &self.prompt {
            PromptState::ConfirmCloseTab {
                session_id,
                tab_id,
                on_closing,
                ..
            } => (session_id.clone(), tab_id.clone(), *on_closing),
            _ => return false,
        };
        let asked = std::mem::replace(&mut self.prompt, PromptState::None);
        if answer == ConfirmAnswer::Cancel || self.refuse_row_change_of(&session_id) {
            return false;
        }
        // A tab that started closing elsewhere since the dialog opened is
        // answered as the wire answers it: already closing.
        if on_closing == dux_core::engine::OnClosing::ForceStop || self.is_closing(&tab_id) {
            self.close_closing_tab(&session_id, &tab_id, on_closing);
            return false;
        }
        if let Err(in_the_way) = self.engine.check_admission(
            &self
                .engine
                .tab_admission(&session_id, TabId::new(tab_id.clone())),
        ) {
            self.set_error(self.engine.terminal_refusal(&in_the_way));
            return false;
        }
        // Judged against the whole row, reserving only the tab that ends.
        let judged = self.engine.pty_row_scope(&tab_id);
        let scope = dux_core::engine::Engine::pty_scope(&tab_id);
        let _reservation = match self.guarded_by(&asked, |app| {
            app.engine.reserve_destruction_judging(&judged, scope)
        }) {
            Ok(reservation) => reservation,
            Err(refused) => {
                self.reopen_naming_attached(asked, refused);
                return false;
            }
        };
        // The strip as the user saw it, and whether the tab on screen is the one
        // going: a close lands beside the closed tab like a browser tab.
        let strip_before = self.session_tab_ids(&session_id);
        let closing_the_tab_on_screen = self.focused_tab_id(&session_id) == tab_id;
        let Some(closed) = self.row_close_tab(&session_id, &tab_id) else {
            return false;
        };
        match closed {
            Ok(outcome) => {
                // The neighbour decides where the user lands when the tab on screen
                // closed; otherwise a promotion, then a live sibling, then the slot tab.
                let strip_now = self.session_tab_ids(&session_id);
                let neighbour = closing_the_tab_on_screen
                    .then(|| dux_core::agent_tabs::tab_after_close(&strip_before, &tab_id))
                    .flatten()
                    .filter(|id| strip_now.iter().any(|now| now == id))
                    .map(str::to_string);
                let target = match (neighbour, &outcome.promoted) {
                    (Some(neighbour), _) => neighbour,
                    (None, Some(promoted)) => promoted.as_str().to_string(),
                    (None, None) => self.engine.first_live_tab(&session_id).unwrap_or_else(|| {
                        self.engine
                            .slot_tab_id_of(SessionIdRef::new(&session_id))
                            .as_str()
                            .to_string()
                    }),
                };
                self.set_focused_tab(&session_id, &target);
                self.rebuild_left_items();
                // A running tab is followed under its busy until its program is
                // gone, where the engine says it closed; one that ran nothing
                // closed already.
                match outcome.closing {
                    Some(busy) => {
                        self.apply_reaction(dux_core::engine::EventReaction::Status(busy.status()));
                    }
                    None => self.set_info(outcome.closed),
                }
            }
            Err(e) => {
                self.set_error(format!("Could not close the tab: {e}"));
            }
        }
        false
    }

    pub(super) fn resolve_confirm_kill_running(&mut self, answer: ConfirmAnswer) -> bool {
        let confirm_prompt = match &self.prompt {
            PromptState::ConfirmKillRunning(confirm_prompt) => confirm_prompt.clone(),
            _ => return false,
        };
        if answer == ConfirmAnswer::Cancel {
            self.prompt = PromptState::KillRunning(confirm_prompt.previous);
            self.set_info(
                "Kill cancelled. Your running agents and companion terminals are unchanged.",
            );
            return false;
        }

        // The dialog asks about ending processes, not people: the guard refuses
        // while somebody else is attached, and the dialog reopens naming them.
        let asked = PromptState::ConfirmKillRunning(confirm_prompt.clone());
        let judged = self.kill_running_judged_scope(&confirm_prompt.target_ids);
        let scope = self.kill_running_scope(&confirm_prompt.target_ids);
        let _reservation = match self.guarded_by(&asked, |app| {
            app.engine.reserve_destruction_judging(&judged, scope)
        }) {
            Ok(reservation) => reservation,
            Err(refused) => {
                self.reopen_naming_attached(asked, refused);
                return false;
            }
        };
        self.prompt = PromptState::None;
        let (agents, terminals, already_gone) =
            self.kill_runtime_targets(&confirm_prompt.target_ids);
        let killed = agents + terminals;
        if killed == 0 {
            self.set_warning(
                "The selected agents or terminals were already gone, so there was nothing left to kill. Refresh Kill Running if you want to review the current runtime list.",
            );
            return false;
        }

        let message = killed_runtime_message(agents, terminals, already_gone);
        if already_gone > 0 {
            self.set_warning(message);
        } else {
            self.set_info(message);
        }
        false
    }

    pub(super) fn resolve_confirm_quit(&mut self, answer: ConfirmAnswer) -> bool {
        let PromptState::ConfirmQuit { attached, .. } = &self.prompt else {
            return answer == ConfirmAnswer::Confirm;
        };
        let attached = attached.clone();
        if answer == ConfirmAnswer::Confirm {
            // Once reserved, nobody can attach to anything here until dux has gone.
            if let Err(now) = self.engine.reserve_quit(&attached) {
                self.prompt.name_attached(now.blockers);
                self.forget_buttons_until_redrawn();
                self.set_warning(
                    "Since this opened, the devices in the way of quitting have changed. Check \
                     who is listed now, then confirm again to quit.",
                );
                return false;
            }
        }
        self.prompt = PromptState::None;
        answer == ConfirmAnswer::Confirm
    }

    pub(crate) fn resolve_confirm_discard_file(&mut self, answer: ConfirmAnswer) -> bool {
        let (file_path, kind, plain_folder) = match &self.prompt {
            PromptState::ConfirmDiscardFile {
                file_path,
                kind,
                plain_folder,
                ..
            } => (file_path.clone(), kind.clone(), *plain_folder),
            _ => return false,
        };
        self.prompt = PromptState::None;
        if answer == ConfirmAnswer::Confirm && plain_folder {
            self.start_plain_folder_discard(&file_path, &kind);
            return false;
        }
        // A folder is deleted whole on a worker, which re-checks live status
        // before it removes anything (see `changes_tree`).
        if answer == ConfirmAnswer::Confirm && kind != dux_core::model::ChangedFileKind::File {
            let folder = ChangedFile {
                status: "?".to_string(),
                path: file_path,
                additions: 0,
                deletions: 0,
                binary: false,
                diff_excluded: false,
                renamed_from: None,
                kind,
                non_utf8_name: false,
            };
            self.start_folder_op(FolderOp::Delete, &folder);
            return false;
        }
        // Discard is the most destructive changes action, so the folder-driven
        // gate applies here too instead of handing git a folder it cannot answer for.
        if answer == ConfirmAnswer::Confirm
            && let Some(worktree) = self.changes_worktree_for_selection()
        {
            // Classified against live git status on the discard's worker just before
            // it acts, so delete-versus-restore agrees with the worktree as it is then.
            let Some(session_id) = self.selected_session().map(|session| session.id.clone()) else {
                return false;
            };
            match self.row_discard_file(&session_id, worktree, file_path) {
                Some(Ok(reaction)) => self.apply_reaction(reaction),
                Some(Err(e)) => {
                    self.set_engine_error_or(&e, |err| format!("Discard failed: {err}").into());
                }
                None => {}
            }
        }
        false
    }

    /// Resolve the create-initial-commit prompt: confirm dispatches the commit to
    /// a worker that registers the project, cancel leaves the repo untouched.
    pub(crate) fn resolve_confirm_create_initial_commit(&mut self, answer: ConfirmAnswer) -> bool {
        let (path, name) = match &self.prompt {
            PromptState::ConfirmCreateInitialCommit { path, name, .. } => {
                (path.clone(), name.clone())
            }
            _ => return false,
        };
        self.prompt = PromptState::None;
        if answer == ConfirmAnswer::Cancel {
            self.set_info(
                "Add cancelled. A project needs at least one commit, so run \"git commit\" (or re-add and confirm) to create the initial commit.",
            );
            return false;
        }
        // The commit runs on a worker; completion posts `InitialCommitCreated`,
        // whose reaction registers the project.
        self.dispatch_create_initial_commit(&path, name);
        false
    }

    /// Resolve the adopt-a-folder prompt: confirm dispatches git init, seed and
    /// initial commit to a worker; cancel restores the browser.
    pub(crate) fn resolve_confirm_init_repo(&mut self, answer: ConfirmAnswer) -> bool {
        let (path, name, return_prompt) =
            match std::mem::replace(&mut self.prompt, PromptState::None) {
                PromptState::ConfirmInitRepo {
                    path,
                    name,
                    return_prompt,
                    ..
                } => (path, name, return_prompt),
                other => {
                    self.prompt = other;
                    return false;
                }
            };
        if answer == ConfirmAnswer::Cancel {
            // Restore the browser exactly as the user left it rather than
            // rebuilding it at the start directory.
            self.prompt = *return_prompt;
            return false;
        }
        self.dispatch_init_repo(&path, name);
        false
    }

    pub(super) fn resolve_confirm_non_default_branch(&mut self) -> bool {
        let (add, branch, checkout_default, default_branch) = match &self.prompt {
            PromptState::ConfirmNonDefaultBranch {
                add,
                current_branch,
                kind,
                checkout_default,
                ..
            } => {
                let default_branch = match kind {
                    BranchWarningKind::Known { default_branch } => Some(default_branch.clone()),
                    BranchWarningKind::Heuristic => None,
                };
                (
                    add.clone(),
                    current_branch.clone(),
                    *checkout_default && default_branch.is_some(),
                    default_branch,
                )
            }
            _ => return false,
        };
        // The box decides the base: ticked, new worktrees branch from the
        // default it checks out; unticked, from the branch the folder is on.
        let leading_branch = dux_core::add_project_plan::project_base_at_add(
            Some(branch.as_str()),
            default_branch.as_deref(),
            if checkout_default {
                dux_core::add_project_plan::DefaultCheckout::CheckOutDefault
            } else {
                dux_core::add_project_plan::DefaultCheckout::StayOnCurrent
            },
        )
        .into_branch();
        self.prompt = PromptState::None;
        if checkout_default {
            // Safe: `checkout_default` is only true when `default_branch` is `Some`.
            let target = default_branch.expect("checkout_default implies known default branch");
            let action = NonDefaultBranchAction::AddProject {
                path: add.path,
                name: add.name,
                leading_branch,
            };
            self.dispatch_non_default_branch_checkout(
                action,
                target,
                "before adding the project",
                None,
            );
        } else if let Err(e) = self.finish_add_project(&add.path, &add.name, branch, leading_branch)
        {
            self.set_error(format!("{e:#}"));
        }
        false
    }

    pub(super) fn resolve_confirm_use_existing_branch(&mut self, answer: ConfirmAnswer) -> bool {
        let old_prompt = std::mem::replace(&mut self.prompt, PromptState::None);
        let PromptState::ConfirmUseExistingBranch {
            mut request,
            branch_name,
            ..
        } = old_prompt
        else {
            return false;
        };
        if answer == ConfirmAnswer::Cancel {
            return false;
        }
        if let CreateAgentRequest::NewProject {
            use_existing_branch,
            ..
        }
        | CreateAgentRequest::PullRequest {
            use_existing_branch,
            ..
        } = &mut request
        {
            *use_existing_branch = true;
        }
        let msg = match &request {
            CreateAgentRequest::NewProject { project, .. }
            | CreateAgentRequest::PullRequest { project, .. } => {
                dux_core::status_text![
                    "Attaching to existing branch ",
                    q(&branch_name),
                    " for project ",
                    q(&project.name),
                    " and launching a fresh session..."
                ]
            }
            // Unreachable: only the two arms above raise the existing-branch
            // confirmation, and a standalone create makes no branch.
            CreateAgentRequest::ForkSession { .. }
            | CreateAgentRequest::ExistingManagedWorktree { .. }
            | CreateAgentRequest::ExternalWorktree { .. }
            | CreateAgentRequest::Standalone { .. }
            | CreateAgentRequest::StandaloneInNewFolder { .. } => unreachable!(),
        };
        if let Err(e) = self.dispatch_create_agent_request(request, msg) {
            self.set_error(format!("{e:#}"));
        }
        false
    }

    /// A click on one of the delete-agent dialog's two branch boxes, which
    /// toggles it only while it is offered and enabled.
    fn toggle_delete_agent_branch_box(&mut self, checkbox_id: OverlayCheckboxId) {
        let PromptState::ConfirmDeleteAgent {
            delete_worktree,
            delete_branch,
            delete_other_branches,
            offer,
            focus,
            target,
            ..
        } = &mut self.prompt
        else {
            return;
        };
        if !target.offers_branch_checkbox(if *delete_worktree {
            dux_core::engine::WorktreeOnDelete::Remove
        } else {
            dux_core::engine::WorktreeOnDelete::Keep
        }) {
            return;
        }
        match checkbox_id {
            OverlayCheckboxId::DeleteAgentBranch if offer.current_answerable() => {
                *delete_branch = Some(!offer.current_ticked(*delete_branch));
                *focus = DeleteAgentFocus::BranchCheckbox;
            }
            OverlayCheckboxId::DeleteAgentOtherBranches if offer.others_answerable() => {
                *delete_other_branches = Some(!offer.others_ticked(*delete_other_branches));
                *focus = DeleteAgentFocus::OtherBranchesCheckbox;
            }
            _ => {}
        }
    }

    pub(super) fn toggle_overlay_checkbox(&mut self, checkbox_id: OverlayCheckboxId) {
        match checkbox_id {
            OverlayCheckboxId::DeleteAgentWorktree => {
                if let PromptState::ConfirmDeleteAgent {
                    delete_worktree,
                    focus,
                    target,
                    ..
                } = &mut self.prompt
                    && target.offers_worktree_checkbox()
                {
                    *delete_worktree = !*delete_worktree;
                    *focus = DeleteAgentFocus::WorktreeCheckbox;
                }
            }
            OverlayCheckboxId::DeleteAgentBranch | OverlayCheckboxId::DeleteAgentOtherBranches => {
                self.toggle_delete_agent_branch_box(checkbox_id);
            }
            OverlayCheckboxId::DeleteAgentFolder => {
                if let PromptState::ConfirmDeleteAgent { target, focus, .. } = &mut self.prompt
                    && target.offers_folder_checkbox()
                {
                    toggle_folder_box(target);
                    *focus = DeleteAgentFocus::FolderCheckbox;
                }
            }
            OverlayCheckboxId::RecreateRestartTabs => {
                if let PromptState::ConfirmRecreateWorkingCopy {
                    restart_offer,
                    restart_tabs,
                    focus,
                    ..
                } = &mut self.prompt
                    && !restart_offer.is_empty()
                {
                    *restart_tabs = !*restart_tabs;
                    *focus = RecreateWorkingCopyFocus::RestartCheckbox;
                }
            }
            OverlayCheckboxId::DeleteWorktreeBranch
            | OverlayCheckboxId::DeleteLeftoverFolderBranches => {
                self.toggle_worktree_manager_branch_box();
            }
            OverlayCheckboxId::RenameSessionBranch => {
                self.toggle_rename_session_branch();
            }
            OverlayCheckboxId::NonDefaultBranchCheckoutDefault => {
                if let PromptState::ConfirmNonDefaultBranch {
                    kind,
                    checkout_default,
                    focus,
                    ..
                } = &mut self.prompt
                    && matches!(kind, BranchWarningKind::Known { .. })
                {
                    *checkout_default = !*checkout_default;
                    *focus = ConfirmNonDefaultBranchFocus::Checkbox;
                }
            }
            OverlayCheckboxId::NameNewAgentRandomizedPetName => {
                self.toggle_name_new_agent_randomized_name();
            }
            OverlayCheckboxId::NameNewAgentCopyChanges => {
                self.toggle_name_new_agent_copy_changes();
            }
            OverlayCheckboxId::NameNewAgentReviewCopy => {
                self.toggle_name_new_agent_review_copy();
            }
            OverlayCheckboxId::CloneProjectRandomizedPetName => {
                self.toggle_clone_randomized_name();
            }
            OverlayCheckboxId::CloneProjectReviewCopy => {
                self.toggle_pr_clone_review_copy();
            }
            OverlayCheckboxId::NameStandaloneAgentRandomizedPetName => {
                self.toggle_name_standalone_agent_randomized_name();
            }
            OverlayCheckboxId::ConfigReloadRecoverOldConfig => {
                if let PromptState::ConfigReloadFailed {
                    recover_old_config,
                    focus,
                    ..
                } = &mut self.prompt
                {
                    *recover_old_config = !*recover_old_config;
                    *focus = ConfigReloadFailedFocus::Checkbox;
                }
            }
        }
    }
}

/// Flip the delete dialog's folder box, where it is offered.
fn toggle_folder_box(target: &mut crate::app::DeleteAgentTarget) {
    if let crate::app::DeleteAgentTarget::Folder {
        created: Some(folder_box),
        ..
    } = target
    {
        folder_box.delete = !folder_box.delete;
    }
}

#[cfg(test)]
mod tests {
    use ratatui::Terminal;
    use ratatui::backend::TestBackend;
    use ratatui::buffer::Buffer;
    use ratatui::crossterm::event::{
        KeyCode, KeyEvent, KeyModifiers, MouseButton, MouseEvent, MouseEventKind,
    };
    use ratatui::layout::Rect;

    use super::super::components::button::BUTTON_GAP;
    use super::super::components::{BUTTON_HEIGHT, button_width_in, shared_button_width};
    use super::super::modal::tests::every_prompt;
    use super::super::modal::{ModalFamily, modal_spec};
    use super::super::test_support::*;
    use super::super::*;
    use super::{ConfirmBodyScroll, ConfirmOwner};
    use crate::app::components::ScrollViewRender;

    /// The smallest terminal dux is expected to be usable in.
    const SMALL: (u16, u16) = (80, 24);
    /// Between the smallest and the roomiest.
    const MEDIUM: (u16, u16) = (100, 30);
    /// Tall and wide enough that nothing a confirm dialog says is ever cut.
    const ROOMY: (u16, u16) = (200, 80);

    fn render_at(app: &mut App, prompt: PromptState, (width, height): (u16, u16)) -> Buffer {
        app.prompt = prompt;
        let mut terminal = Terminal::new(TestBackend::new(width, height)).expect("terminal");
        terminal.draw(|frame| app.render(frame)).expect("render");
        terminal.backend().buffer().clone()
    }

    /// Paint the prompt that is open now again, after a key or a click.
    fn rerender(app: &mut App, size: (u16, u16)) -> Buffer {
        let prompt = app.prompt.clone();
        render_at(app, prompt, size)
    }

    fn row_text(buf: &Buffer, y: u16, from: u16, to: u16) -> String {
        (from..to).map(|x| buf[(x, y)].symbol()).collect()
    }

    /// The words painted inside the modal's border ring, top to bottom. Two
    /// renders of the same dialog that wrap at different widths still say the
    /// same words, so a word missing from one of them was cut.
    fn modal_words(buf: &Buffer, modal: Rect) -> Vec<String> {
        let inner_x = modal.x + 1;
        let inner_right = modal.right().saturating_sub(1);
        (modal.y + 1..modal.bottom().saturating_sub(1))
            .flat_map(|y| {
                row_text(buf, y, inner_x, inner_right)
                    .split_whitespace()
                    .map(str::to_string)
                    .collect::<Vec<_>>()
            })
            .collect()
    }

    /// The Cancel-side and act-side button rects a Confirm dialog published, in
    /// that order.
    fn confirm_buttons(layout: &OverlayMouseLayout) -> Option<[Rect; 2]> {
        use OverlayMouseLayout as L;
        Some(match *layout {
            L::ConfirmKillRunning {
                cancel_button,
                kill_button,
            } => [cancel_button, kill_button],
            L::ConfirmDeleteAgent {
                cancel_button,
                delete_button,
                ..
            }
            | L::ConfirmDeleteWorktree {
                cancel_button,
                delete_button,
                ..
            }
            | L::ConfirmDeleteLeftoverFolder {
                cancel_button,
                delete_button,
                ..
            }
            | L::ConfirmDeleteTerminal {
                cancel_button,
                delete_button,
            }
            | L::ConfirmDeleteMacro {
                cancel_button,
                delete_button,
            } => [cancel_button, delete_button],
            L::ConfirmCloseTab {
                cancel_button,
                confirm_button,
            }
            | L::ConfirmStopTab {
                cancel_button,
                confirm_button,
            }
            | L::ConfirmDetachAgent {
                cancel_button,
                confirm_button,
            }
            | L::ConfirmRecreateWorkingCopy {
                cancel_button,
                confirm_button,
                ..
            }
            | L::ConfirmCheckoutDefaultBranch {
                cancel_button,
                confirm_button,
            }
            | L::ConfirmChangeBaseBranch {
                cancel_button,
                confirm_button,
            }
            | L::ConfirmDeleteProject {
                cancel_button,
                confirm_button,
            }
            | L::ConfirmRemoveProject {
                cancel_button,
                confirm_button,
            } => [cancel_button, confirm_button],
            L::ConfirmQuit {
                cancel_button,
                quit_button,
            } => [cancel_button, quit_button],
            L::ConfirmDiscardFile {
                cancel_button,
                discard_button,
            } => [cancel_button, discard_button],
            L::ConfirmCreateInitialCommit {
                cancel_button,
                create_button,
            } => [cancel_button, create_button],
            L::ConfirmInitRepo {
                cancel_button,
                init_button,
            } => [cancel_button, init_button],
            L::ConfirmNonDefaultBranch {
                cancel_button,
                add_button,
                ..
            } => [cancel_button, add_button],
            L::ConfirmUseExistingBranch {
                cancel_button,
                use_button,
            } => [cancel_button, use_button],
            L::ConfigReloadFailed {
                close_button,
                apply_button,
                ..
            } => [close_button, apply_button],
            L::StopPrograms {
                keep_button,
                stop_button,
            } => [keep_button, stop_button],
            _ => return None,
        })
    }

    /// Labels a button row reserves width for without painting them in this
    /// state, with the reason: (fixture, label).
    ///
    /// The non-default-branch dialog swaps its act label with its checkbox, and
    /// sizes the row for both so a toggle never moves the buttons under the
    /// pointer. The stop-programs dialog sizes its row for its longest act
    /// label, which it shows once other devices are attached.
    const RESERVED_LABELS: &[(&str, &str)] = &[
        ("ConfirmNonDefaultBranch", "Check Out & Add"),
        ("ConfirmNonDefaultBranch(heuristic)", "Check Out & Add"),
        ("StopPrograms", "Stop and delete anyway"),
    ];

    /// Every Confirm-family dialog: the registry's own fixtures, so a new one is
    /// covered the moment it has a fixture, plus the heaviest real states of the
    /// dialogs whose bodies grow with their state.
    #[expect(
        clippy::too_many_lines,
        reason = "a table of every confirmation dialog, one entry each"
    )]
    fn confirm_dialogs(app: &App) -> Vec<(&'static str, PromptState)> {
        let mut dialogs: Vec<(&'static str, PromptState)> = every_prompt(app)
            .into_iter()
            .filter(|(_, prompt)| {
                modal_spec(prompt).map(|spec| spec.family) == Some(ModalFamily::Confirm)
            })
            .collect();
        assert!(
            dialogs.len() >= 18,
            "the registry declares fewer Confirm dialogs than expected: {:?}",
            dialogs.iter().map(|(name, _)| *name).collect::<Vec<_>>()
        );
        let project = app.engine.projects[0].clone();
        dialogs.extend([
            (
                "ConfirmDeleteAgent(worktree, existing branch)",
                PromptState::ConfirmDeleteAgent {
                    offer: crate::app::DeleteBranchOffer::Pending,
                    attached: Vec::new(),
                    delete_branch: Some(false),
                    delete_other_branches: None,
                    session_id: "s1".to_string(),
                    agent_label: "my cool agent".to_string(),
                    target: DeleteAgentTarget::Managed {
                        branch_name: "feature/drifted-name".to_string(),
                        worktree_shared: false,
                    },
                    focus: DeleteAgentFocus::Cancel,
                    delete_worktree: true,
                },
            ),
            (
                "ConfirmDeleteAgent(shared worktree)",
                PromptState::ConfirmDeleteAgent {
                    offer: crate::app::DeleteBranchOffer::Pending,
                    attached: Vec::new(),
                    delete_branch: Some(false),
                    delete_other_branches: None,
                    session_id: "s1".to_string(),
                    agent_label: "my cool agent".to_string(),
                    target: DeleteAgentTarget::Managed {
                        branch_name: "b".to_string(),
                        worktree_shared: true,
                    },
                    focus: DeleteAgentFocus::Cancel,
                    delete_worktree: false,
                },
            ),
            (
                "ConfirmDeleteAgent(standalone)",
                PromptState::ConfirmDeleteAgent {
                    offer: crate::app::DeleteBranchOffer::Pending,
                    attached: Vec::new(),
                    delete_branch: Some(false),
                    delete_other_branches: None,
                    session_id: "s1".to_string(),
                    agent_label: "my cool agent".to_string(),
                    target: DeleteAgentTarget::Folder {
                        folder_label: "~/notes/my project".to_string(),
                        created: None,
                    },
                    focus: DeleteAgentFocus::Cancel,
                    delete_worktree: false,
                },
            ),
            (
                "ConfirmDeleteWorktree(dirty)",
                PromptState::ConfirmDeleteWorktree(Box::new(ConfirmDeleteWorktreePrompt {
                    previous: ManageWorktreesPrompt {
                        return_to: None,
                        project: project.clone(),
                        entries: Vec::new(),
                        others: Vec::new(),
                        leftovers: Vec::new(),
                        loading: false,
                        selected: None,
                        error: None,
                    },
                    project: project.clone(),
                    path: std::path::PathBuf::from("/tmp/worktrees/demo/some-long-branch"),
                    label: "some-long-branch".to_string(),
                    branch: Some("some-long-branch".to_string()),
                    maker: dux_core::worktree_manager::ManagerMaker::Dux,
                    dirty: dux_core::worktree_manager::DirtyState::Dirty { files: None },
                    delete_branch: true,
                    focus: DeleteWorktreeFocus::Cancel,
                })),
            ),
            (
                "ConfirmNonDefaultBranch(heuristic)",
                PromptState::ConfirmNonDefaultBranch {
                    add: PendingProjectAdd {
                        path: project.path.clone(),
                        name: project.name.clone(),
                    },
                    current_branch: "feature".to_string(),
                    kind: dux_core::worker::BranchWarningKind::Heuristic,
                    focus: ConfirmNonDefaultBranchFocus::Cancel,
                    checkout_default: false,
                },
            ),
            (
                "ConfirmInitRepo(gitignore)",
                PromptState::ConfirmInitRepo {
                    path: "/home/ada/projects/something".to_string(),
                    name: "something".to_string(),
                    candidates: vec![
                        "node_modules/".to_string(),
                        "target/".to_string(),
                        ".env".to_string(),
                    ],
                    focus: ConfirmFocus::Cancel,
                    return_prompt: Box::new(PromptState::None),
                },
            ),
            (
                "ConfirmKillRunning(mixed)",
                PromptState::ConfirmKillRunning(ConfirmKillRunningPrompt {
                    attached: Vec::new(),
                    previous: KillRunningPrompt {
                        runtimes: Vec::new(),
                        list: SearchableList::new(),
                        selected_ids: std::collections::HashSet::new(),
                        focus: KillRunningFocus::List,
                    },
                    action: KillRunningAction::Visible,
                    target_ids: vec![
                        RuntimeTargetId::Agent("a".to_string()),
                        RuntimeTargetId::Terminal("t".to_string()),
                    ],
                    focus: ConfirmFocus::Cancel,
                }),
            ),
            ("ConfirmRecreateWorkingCopy(restart)", restart_prompt()),
            (
                "ConfirmDeleteTerminal(foreground)",
                PromptState::ConfirmDeleteTerminal {
                    on_closing: dux_core::engine::OnClosing::Leave,
                    attached: Vec::new(),
                    whole_row: None,
                    terminal_id: "t1".to_string(),
                    terminal_label: "My Cool Terminal".to_string(),
                    foreground_cmd: Some("vim".to_string()),
                    focus: ConfirmFocus::Cancel,
                },
            ),
        ]);
        dialogs
    }

    /// The row of the scroll marker in `modal`'s right border column, and the
    /// glyph, when the dialog scrolls.
    fn scroll_marker(buf: &Buffer, modal: Rect) -> Option<(u16, char)> {
        let column = modal.right() - 1;
        (modal.y + 1..modal.bottom() - 1).find_map(|y| {
            let glyph = buf[(column, y)].symbol().chars().next()?;
            matches!(glyph, '↓' | '↑' | '↕').then_some((y, glyph))
        })
    }

    /// Every word the open dialog says, read off the screen at `size`. A body
    /// that scrolls is read the way a user reads it: one row at a time with the
    /// dialog's own line-scroll key until the marker says there is nothing
    /// left below, collecting each row that scrolls into view.
    fn read_whole_dialog(app: &mut App, size: (u16, u16)) -> (Vec<String>, Buffer, Rect) {
        let first = rerender(app, size);
        let modal = app.overlay_layout.frame.get().expect("a modal was painted");
        let Some((marker_row, _)) = scroll_marker(&first, modal) else {
            return (modal_words(&first, modal), first, modal);
        };
        let inner = |buf: &Buffer, y: u16| row_text(buf, y, modal.x + 1, modal.right() - 1);
        let mut rows: Vec<String> = (modal.y + 1..=marker_row)
            .map(|y| inner(&first, y))
            .collect();
        let mut last = first;
        for _ in 0..500 {
            if scroll_marker(&last, modal).is_some_and(|(_, glyph)| glyph == '↑') {
                break;
            }
            app.handle_key(key(KeyCode::Down)).expect("scroll one row");
            last = rerender(app, size);
            rows.push(inner(&last, marker_row));
        }
        rows.extend((marker_row + 1..modal.bottom() - 1).map(|y| inner(&last, y)));
        let words = rows
            .iter()
            .flat_map(|row| row.split_whitespace().map(str::to_string))
            .collect();
        (words, last, modal)
    }

    /// Every Confirm dialog, painted on an 80x24 terminal, says every word it
    /// says on a roomy one, and shows both of its buttons whole. A body too
    /// tall for the screen may scroll, and then scrolling it must reach every
    /// word. A dialog sized by a percentage of the screen would leave room for
    /// one row of prose at this size and drop the rest without a word.
    #[test]
    fn every_confirm_dialog_fits_an_80x24_terminal_uncut() {
        let mut app = test_app(default_bindings());
        let mut failures = Vec::new();
        for (name, prompt) in confirm_dialogs(&app) {
            let roomy = render_at(&mut app, prompt.clone(), ROOMY);
            let roomy_modal = app.overlay_layout.frame.get().expect("a modal was painted");
            let want = modal_words(&roomy, roomy_modal);

            app.prompt = prompt;
            let (got, small, modal) = read_whole_dialog(&mut app, SMALL);
            if got != want {
                failures.push(format!(
                    "{name}: at 80x24 it says\n  {got:?}\nbut on a roomy screen\n  {want:?}\n{}",
                    screen(&small)
                ));
                continue;
            }
            let Some(buttons) = confirm_buttons(&app.overlay_layout.active) else {
                failures.push(format!("{name}: published no Cancel/act button pair"));
                continue;
            };
            for button in buttons {
                let inside = button.x > modal.x
                    && button.right() < modal.right()
                    && button.y > modal.y
                    && button.bottom() < modal.bottom();
                if !inside || button.height != 3 {
                    failures.push(format!(
                        "{name}: button {button:?} is not whole inside the dialog {modal:?}\n{}",
                        screen(&small)
                    ));
                }
            }
        }
        assert!(failures.is_empty(), "{}", failures.join("\n\n"));
    }

    /// Every Confirm dialog's two buttons obey one rule: the width the shared
    /// sizing gives each label (one column more for a label that cannot be
    /// centred in the shared width), the one gap between them, and
    /// centred as a pair. Checked on an 80x24 terminal and a roomy one.
    #[test]
    fn every_confirm_dialogs_buttons_share_one_width_and_gap_rule() {
        let mut app = test_app(default_bindings());
        let mut failures = Vec::new();
        for size in [SMALL, ROOMY] {
            for (name, prompt) in confirm_dialogs(&app) {
                let buf = render_at(&mut app, prompt, size);
                let modal = app.overlay_layout.frame.get().expect("a modal was painted");
                let Some([left, right]) = confirm_buttons(&app.overlay_layout.active) else {
                    failures.push(format!("{name}: published no Cancel/act button pair"));
                    continue;
                };
                let label = |rect: Rect| {
                    row_text(&buf, rect.y + 1, rect.x + 1, rect.right() - 1)
                        .trim()
                        .to_string()
                };
                let mut labels = vec![label(left), label(right)];
                labels.extend(
                    RESERVED_LABELS
                        .iter()
                        .filter(|(fixture, _)| *fixture == name)
                        .map(|(_, reserved)| reserved.to_string()),
                );
                let label_refs: Vec<&str> = labels.iter().map(String::as_str).collect();
                let shared = shared_button_width(&label_refs);
                let want_left = button_width_in(shared, &labels[0]);
                let want_right = button_width_in(shared, &labels[1]);
                let gap = right.x.saturating_sub(left.right());
                let left_slack = left.x - (modal.x + 1);
                let right_slack = (modal.right() - 1) - right.right();
                if left.width != want_left
                    || right.width != want_right
                    || gap != BUTTON_GAP
                    || left.y != right.y
                    || right_slack.abs_diff(left_slack) > 1
                {
                    failures.push(format!(
                        "{name} at {size:?}: buttons {left:?} and {right:?} labelled {labels:?} \
                         want widths {want_left} and {want_right} and gap {BUTTON_GAP}, centred in {modal:?}"
                    ));
                }
            }
        }
        assert!(failures.is_empty(), "{}", failures.join("\n"));
    }

    fn key(code: KeyCode) -> KeyEvent {
        KeyEvent::new(code, KeyModifiers::NONE)
    }

    /// Every dialog that is not a Confirm dialog: the registry's own fixtures
    /// plus the states of the dialogs whose layout differs from their fixture.
    fn other_dialogs(app: &App) -> Vec<(&'static str, PromptState)> {
        let mut dialogs: Vec<(&'static str, PromptState)> = every_prompt(app)
            .into_iter()
            .filter(|(_, prompt)| {
                modal_spec(prompt).is_some_and(|spec| spec.family != ModalFamily::Confirm)
            })
            .collect();
        dialogs.push((
            "NameStandaloneAgent(new folder)",
            PromptState::NameStandaloneAgent {
                folder: crate::app::StandaloneFolder::New,
                input: TextInput::new(),
                randomize_name: false,
                randomized_name: None,
                focus: crate::app::NameStandaloneAgentFocus::Input,
            },
        ));
        dialogs.push((
            "PullRequestInput(no project)",
            PromptState::PullRequestInput {
                focus: crate::app::PullRequestInputFocus::Input,
                project: None,
                input: TextInput::new(),
            },
        ));
        for error in [None, Some("The folder check stopped unexpectedly.")] {
            dialogs.push((
                "CloneProject(pull request, projects to choose)",
                PromptState::CloneProject {
                    address: TextInput::new(),
                    destination: TextInput::with_text("/srv/mine".to_string()),
                    destination_edited: true,
                    start_folder: std::path::PathBuf::from("/srv/mine"),
                    agent_name: TextInput::new(),
                    randomize_name: false,
                    randomized_name: None,
                    focus: CloneProjectFocus::Destination,
                    pull_request: Some(Box::new(crate::app::PullRequestClone {
                        offer: dux_core::pr_reference::PullRequestCloneFacts {
                            address: "github.com/acme/widget.git".to_string(),
                            host: "github.com".to_string(),
                            owner_repo: "acme/widget".to_string(),
                            number: 3,
                            title: "Add the auth check".to_string(),
                            state: "OPEN".to_string(),
                            head_branch: "fix-auth".to_string(),
                            head_oid: None,
                            review_copy: dux_core::status_text::ReviewCopyOutlook::NotNeeded,
                        },
                        reference: "acme/widget#3".to_string(),
                        incomplete_summary: None,
                        has_projects: true,
                        folder: crate::app::PrFolder::Free,
                        review_copy: dux_core::status_text::ReviewCopyOutlook::NotNeeded,
                        review_copy_agreed: false,
                        checked_review: None,
                        edits: 0,
                        checking: false,
                        check_purpose: crate::app::pr_clone::PrFolderCheck::Open,
                        error: error.map(|text| text.to_string().into()),
                    })),
                },
            ));
        }
        dialogs
    }

    /// Every dialog that is not a Confirm dialog paints a frame that sits on an
    /// 80x24 terminal, with each button whole inside it, and on a short
    /// terminal (60x16 and 40x12) paints no button outside its own frame.
    #[test]
    fn every_other_dialog_fits_80x24_and_draws_no_button_outside_its_frame_on_a_short_screen() {
        use super::super::components::button::DRAWN;

        let mut app = test_app(default_bindings());
        let mut failures = Vec::new();
        for (name, prompt) in other_dialogs(&app) {
            for size in [SMALL, (60, 16), (40, 12)] {
                DRAWN.with_borrow_mut(Vec::clear);
                let buf = render_at(&mut app, prompt.clone(), size);
                let Some(modal) = app.overlay_layout.frame.get() else {
                    failures.push(format!("{name} at {size:?}: recorded no dialog frame"));
                    continue;
                };
                let screen_area = Rect::new(0, 0, size.0, size.1);
                if modal.intersection(screen_area) != modal {
                    failures.push(format!(
                        "{name} at {size:?}: frame {modal:?} leaves the screen"
                    ));
                }
                for button in DRAWN.with_borrow(Clone::clone) {
                    if button.is_empty() || button == modal {
                        continue;
                    }
                    let inside = button.intersection(modal) == button;
                    let whole = size != SMALL
                        || button.height < BUTTON_HEIGHT
                        || (buf[(button.x, button.y)].symbol() == "╭"
                            && buf[(button.right() - 1, button.bottom() - 1)].symbol() == "╯");
                    if !inside || !whole {
                        failures.push(format!(
                            "{name} at {size:?}: button {button:?} is not whole inside {modal:?}\n{}",
                            screen(&buf)
                        ));
                    }
                }
            }
        }
        assert!(failures.is_empty(), "{}", failures.join("\n\n"));
    }

    /// Every button of every dialog, drawn whole and with its label uncut, has
    /// as many columns of padding left of the label as right of it.
    #[test]
    fn every_dialogs_buttons_have_the_same_padding_left_and_right_of_the_label() {
        use super::super::components::button::DRAWN;

        let mut app = test_app(default_bindings());
        let mut dialogs = other_dialogs(&app);
        dialogs.extend(confirm_dialogs(&app));
        let mut dialogs: Vec<(String, PromptState)> = dialogs
            .into_iter()
            .map(|(name, prompt)| (name.to_string(), prompt))
            .collect();
        // The labels a guarded dialog takes on when someone else is using what
        // it ends: "Quit anyway", "Stop and delete anyway".
        let someone_else = dux_core::attachments::Blocker {
            surface: dux_core::attachments::Surface::Browser,
            device: Some("Firefox".to_string()),
            address: Some("10.0.0.7".to_string()),
            verified: false,
            driving: true,
            target: dux_core::attachments::Target {
                kind: dux_core::attachments::TargetKind::Tab,
                id: "s1-slot".to_string(),
                agent: Some(app.engine.sessions[0].id.clone()),
            },
        };
        let guarded: Vec<(String, PromptState)> = dialogs
            .iter()
            .filter_map(|(name, prompt)| {
                let mut named = prompt.clone();
                named.name_attached(vec![someone_else.clone()]);
                (!named.attached().is_empty()).then(|| (format!("{name} (attached)"), named))
            })
            .collect();
        assert!(
            guarded.len() >= 8,
            "too few dialogs took the attached labels: {:?}",
            guarded.iter().map(|(name, _)| name).collect::<Vec<_>>()
        );
        dialogs.extend(guarded);
        let mut failures = Vec::new();
        let mut measured = 0;
        for (name, prompt) in dialogs {
            for size in [SMALL, MEDIUM, ROOMY] {
                DRAWN.with_borrow_mut(Vec::clear);
                let buf = render_at(&mut app, prompt.clone(), size);
                let Some(modal) = app.overlay_layout.frame.get() else {
                    continue;
                };
                for button in DRAWN.with_borrow(Clone::clone) {
                    let whole = button.height == BUTTON_HEIGHT
                        && button != modal
                        && button.intersection(modal) == button
                        && buf[(button.x, button.y)].symbol() == "\u{256d}"
                        && buf[(button.right() - 1, button.bottom() - 1)].symbol() == "\u{256f}";
                    if !whole {
                        continue;
                    }
                    let inside: Vec<&str> = (button.x + 1..button.right() - 1)
                        .map(|x| buf[(x, button.y + 1)].symbol())
                        .collect();
                    if inside.iter().rev().find(|c| **c != " ") == Some(&"\u{2026}") {
                        continue;
                    }
                    let left = inside.iter().take_while(|c| **c == " ").count();
                    let right = inside.iter().rev().take_while(|c| **c == " ").count();
                    measured += 1;
                    if left != right {
                        failures.push(format!(
                            "{name} at {size:?}: button {button:?} pads {left} left and {right} right: {inside:?}"
                        ));
                    }
                }
            }
        }
        assert!(measured > 0, "no button was measured");
        assert!(failures.is_empty(), "{}", failures.join("\n"));
    }

    /// Every button in every dialog has a blank row above it and one below it,
    /// or the dialog's border there when that border carries no text. A row of
    /// buttons side by side is one button, and a dialog that records no frame
    /// fails rather than going unchecked.
    #[test]
    fn every_dialogs_buttons_have_a_blank_row_above_and_below() {
        use super::super::components::button::DRAWN;

        let mut app = test_app(default_bindings());
        let mut dialogs = other_dialogs(&app);
        dialogs.extend(confirm_dialogs(&app));
        let mut failures = Vec::new();
        for (name, prompt) in dialogs {
            for size in [SMALL, MEDIUM, ROOMY] {
                DRAWN.with_borrow_mut(Vec::clear);
                let welcome = matches!(prompt, PromptState::FirstLoad(_));
                let buf = render_at(&mut app, prompt.clone(), size);
                let Some(modal) = app.overlay_layout.frame.get() else {
                    failures.push(format!("{name} at {size:?}: recorded no dialog frame"));
                    continue;
                };
                let buttons: Vec<Rect> = DRAWN.with_borrow(|drawn| {
                    drawn
                        .iter()
                        .copied()
                        .filter(|rect| {
                            !rect.is_empty() && rect.intersection(modal) == *rect && *rect != modal
                        })
                        .collect()
                });
                // A border row is blank only when it is all rule: a hint or a
                // title in it is text.
                let blank = |y: u16, from: u16, to: u16| {
                    if y < modal.y || y >= modal.bottom() {
                        return false;
                    }
                    let text = row_text(&buf, y, from, to);
                    if y == modal.y || y == modal.bottom() - 1 {
                        text.chars().all(|c| c == '─' || c == ' ')
                    } else {
                        text.trim().is_empty()
                    }
                };
                for button in &buttons {
                    // Buttons side by side are one: read the rows across the
                    // whole inside of the dialog. The welcome screen keeps its
                    // art and rule beside the prose, so it reads from its
                    // leftmost button to the right edge instead.
                    let from = if welcome {
                        buttons
                            .iter()
                            .filter(|other| other.y == button.y)
                            .map(|other| other.x)
                            .min()
                            .unwrap_or(button.x)
                    } else {
                        modal.x + 1
                    };
                    let to = modal.right() - 1;
                    if !blank(button.y.wrapping_sub(1), from, to)
                        || !blank(button.bottom(), from, to)
                    {
                        failures.push(format!(
                            "{name} at {size:?}: button {button:?} has no blank row above or below it\n{}",
                            screen(&buf)
                        ));
                    }
                }
            }
        }
        assert!(failures.is_empty(), "{}", failures.join("\n\n"));
    }

    /// A Confirm dialog whose body cannot fit the terminal scrolls it the way
    /// the welcome and "What's new" screens scroll theirs: the rows that fit,
    /// a direction marker in the right border column, and the buttons still
    /// whole below. The dialog's scroll keys reach the rest.
    #[test]
    fn a_confirm_body_too_tall_for_the_screen_scrolls_with_the_shared_marker() {
        let mut app = test_app(default_bindings());
        let prompt = PromptState::ConfirmRecreateWorkingCopy {
            session_id: "s1".to_string(),
            worktree_path: std::path::PathBuf::from("/tmp/worktrees/repo/feat"),
            branch_name: "feat".to_string(),
            source_branch: "main".to_string(),
            conversation_resumes: false,
            running_tabs: dux_core::working_copy::RunningTabs {
                follows: vec!["claude".to_string()],
                restartable: vec!["codex".to_string()],
                left_running: Vec::new(),
            },
            restart_offer: Vec::new(),
            restart_tabs: false,
            focus: RecreateWorkingCopyFocus::Cancel,
            attached: Vec::new(),
        };
        let roomy = render_at(&mut app, prompt.clone(), ROOMY);
        let roomy_modal = app.overlay_layout.frame.get().expect("modal");
        let [roomy_cancel, _] = confirm_buttons(&app.overlay_layout.active).expect("buttons");
        // The body's last word: the last one above the buttons.
        let last_word = (roomy_modal.y + 1..roomy_cancel.y)
            .flat_map(|y| {
                row_text(&roomy, y, roomy_modal.x + 1, roomy_modal.right() - 1)
                    .split_whitespace()
                    .map(str::to_string)
                    .collect::<Vec<_>>()
            })
            .last()
            .expect("a body");

        let tiny = (60, 14);
        let top = render_at(&mut app, prompt, tiny);
        let modal = app.overlay_layout.frame.get().expect("modal");
        assert!(
            modal.height <= tiny.1,
            "the dialog is clamped to the screen"
        );
        let border_column: String = (modal.y..modal.bottom())
            .map(|y| top[(modal.right() - 1, y)].symbol().to_string())
            .collect();
        assert!(
            border_column.contains('↓'),
            "the more-below marker sits in the right border column:\n{}",
            screen(&top)
        );
        assert!(
            !modal_words(&top, modal).contains(&last_word),
            "the body's tail is below the fold at first:\n{}",
            screen(&top)
        );
        let buttons = confirm_buttons(&app.overlay_layout.active).expect("buttons");
        assert!(buttons.iter().all(|b| b.bottom() < modal.bottom()));

        app.handle_key(key(KeyCode::End))
            .expect("scroll to the end");
        let scrolled = app.prompt.clone();
        let bottom = render_at(&mut app, scrolled, tiny);
        let words = modal_words(&bottom, modal);
        assert!(
            words.contains(&last_word),
            "scrolling to the end reveals the last word {last_word:?}:\n{}",
            screen(&bottom)
        );
        let border_column: String = (modal.y..modal.bottom())
            .map(|y| bottom[(modal.right() - 1, y)].symbol().to_string())
            .collect();
        assert!(border_column.contains('↑'), "{}", screen(&bottom));
        assert!(
            words.contains(&"Cancel".to_string()) && words.contains(&"Recreate".to_string()),
            "the buttons stay on screen while the body scrolls:\n{}",
            screen(&bottom)
        );
        assert!(
            matches!(app.prompt, PromptState::ConfirmRecreateWorkingCopy { .. }),
            "a scroll key never acts on the dialog"
        );
    }

    fn mouse(kind: MouseEventKind, column: u16, row: u16) -> MouseEvent {
        MouseEvent {
            kind,
            column,
            row,
            modifiers: KeyModifiers::NONE,
        }
    }

    fn click(app: &mut App, column: u16, row: u16) {
        app.handle_mouse(mouse(MouseEventKind::Down(MouseButton::Left), column, row));
        app.handle_mouse(mouse(MouseEventKind::Up(MouseButton::Left), column, row));
    }

    /// The wheel scrolls a Confirm body that does not fit, a notch at a time,
    /// and the marker turns once the tail is in view.
    #[test]
    fn the_wheel_scrolls_a_confirm_body_that_does_not_fit() {
        let mut app = test_app(default_bindings());
        let tiny = (60, 14);
        let prompt = PromptState::ConfirmRecreateWorkingCopy {
            session_id: "s1".to_string(),
            worktree_path: std::path::PathBuf::from("/tmp/worktrees/repo/feat"),
            branch_name: "feat".to_string(),
            source_branch: "main".to_string(),
            conversation_resumes: true,
            running_tabs: dux_core::working_copy::RunningTabs {
                follows: vec!["claude".to_string()],
                restartable: Vec::new(),
                left_running: Vec::new(),
            },
            restart_offer: Vec::new(),
            restart_tabs: false,
            focus: RecreateWorkingCopyFocus::Cancel,
            attached: Vec::new(),
        };
        let top = render_at(&mut app, prompt, tiny);
        let modal = app.overlay_layout.frame.get().expect("modal");
        let (marker_row, glyph) = scroll_marker(&top, modal).expect("the body scrolls");
        assert_eq!(glyph, '↓');
        let first_row = row_text(&top, modal.y + 1, modal.x + 1, modal.right() - 1);

        app.handle_mouse(mouse(MouseEventKind::ScrollDown, modal.x + 5, marker_row));
        let scrolled = rerender(&mut app, tiny);
        let fourth_row = row_text(&top, modal.y + 4, modal.x + 1, modal.right() - 1);
        assert_eq!(
            row_text(&scrolled, modal.y + 1, modal.x + 1, modal.right() - 1),
            fourth_row,
            "one notch scrolls three rows:\n{}",
            screen(&scrolled)
        );

        for _ in 0..50 {
            app.handle_mouse(mouse(MouseEventKind::ScrollDown, modal.x + 5, marker_row));
        }
        let bottom = rerender(&mut app, tiny);
        assert_eq!(scroll_marker(&bottom, modal).map(|(_, g)| g), Some('↑'));

        for _ in 0..50 {
            app.handle_mouse(mouse(MouseEventKind::ScrollUp, modal.x + 5, marker_row));
        }
        let back = rerender(&mut app, tiny);
        assert_eq!(
            row_text(&back, modal.y + 1, modal.x + 1, modal.right() - 1),
            first_row
        );
    }

    /// A Confirm dialog that fits keeps every key it had: the scroll keys are
    /// not taken from it, so the focus keys and the rest behave as before.
    #[test]
    fn a_confirm_dialog_that_fits_keeps_its_keys() {
        let mut app = test_app(default_bindings());
        let prompt = PromptState::ConfirmQuit {
            agent_count: 1,
            terminal_count: 0,
            attached: Vec::new(),
            focus: ConfirmFocus::Cancel,
        };
        let buf = render_at(&mut app, prompt, SMALL);
        let modal = app.overlay_layout.frame.get().expect("modal");
        assert_eq!(scroll_marker(&buf, modal), None, "{}", screen(&buf));
        assert!(!app.scroll_confirm_body_for(&key(KeyCode::Down)));
        app.handle_key(key(KeyCode::Right)).expect("move focus");
        assert!(matches!(
            app.prompt,
            PromptState::ConfirmQuit {
                focus: ConfirmFocus::Confirm,
                ..
            }
        ));
    }

    /// A scroll offset belongs to the dialog it was scrolled in: another dialog
    /// opens at the top, and so does the same one opened again after closing.
    #[test]
    fn a_scroll_offset_does_not_outlive_its_dialog() {
        let mut app = test_app(default_bindings());
        let tiny = (60, 14);
        let prompt = PromptState::ConfirmRecreateWorkingCopy {
            session_id: "s1".to_string(),
            worktree_path: std::path::PathBuf::from("/tmp/worktrees/repo/feat"),
            branch_name: "feat".to_string(),
            source_branch: "main".to_string(),
            conversation_resumes: true,
            running_tabs: dux_core::working_copy::RunningTabs {
                follows: vec!["claude".to_string()],
                restartable: Vec::new(),
                left_running: Vec::new(),
            },
            restart_offer: Vec::new(),
            restart_tabs: false,
            focus: RecreateWorkingCopyFocus::Cancel,
            attached: Vec::new(),
        };
        let top = render_at(&mut app, prompt.clone(), tiny);
        let modal = app.overlay_layout.frame.get().expect("modal");
        let first_row = row_text(&top, modal.y + 1, modal.x + 1, modal.right() - 1);
        app.handle_key(key(KeyCode::End)).expect("scroll");
        rerender(&mut app, tiny);
        render_at(&mut app, PromptState::None, tiny);
        let reopened = render_at(&mut app, prompt, tiny);
        assert_eq!(
            row_text(&reopened, modal.y + 1, modal.x + 1, modal.right() - 1),
            first_row
        );
    }

    /// Every Confirm dialog's buttons still take clicks where they are now
    /// painted: a click on the Cancel-side button closes the dialog, and a
    /// click on the gap between the two buttons does nothing at all.
    #[test]
    fn every_confirm_dialogs_moved_buttons_take_clicks() {
        let mut app = test_app(default_bindings());
        let mut failures = Vec::new();
        for (name, prompt) in confirm_dialogs(&app) {
            render_at(&mut app, prompt, SMALL);
            // As painted: a project confirmation recounts its agents at paint.
            let painted = format!("{:?}", app.prompt);
            let [cancel, act] = confirm_buttons(&app.overlay_layout.active).expect("buttons");

            let gap_column = cancel.right() + (act.x - cancel.right()) / 2;
            click(&mut app, gap_column, cancel.y + 1);
            if format!("{:?}", app.prompt) != painted {
                failures.push(format!("{name}: a click between the buttons changed it"));
                continue;
            }

            click(&mut app, cancel.x + cancel.width / 2, cancel.y + 1);
            if modal_spec(&app.prompt).map(|spec| spec.family) == Some(ModalFamily::Confirm) {
                failures.push(format!(
                    "{name}: a click on its Cancel-side button at {cancel:?} left it open"
                ));
            }
        }
        assert!(failures.is_empty(), "{}", failures.join("\n"));
    }

    /// Bindings with `extra` keys added to `action`'s defaults, the way a user
    /// writes them in `[keys]`.
    fn bindings_with(action: &str, keys: &[&str]) -> crate::keybindings::RuntimeBindings {
        let mut config = crate::config::KeysConfig::default();
        config.bindings.insert(
            action.to_string(),
            keys.iter().map(std::string::ToString::to_string).collect(),
        );
        crate::keybindings::RuntimeBindings::from_keys_config(&config)
    }

    fn long_recreate_prompt() -> PromptState {
        PromptState::ConfirmRecreateWorkingCopy {
            session_id: "s1".to_string(),
            worktree_path: std::path::PathBuf::from("/tmp/worktrees/repo/feat"),
            branch_name: "feat".to_string(),
            source_branch: "main".to_string(),
            conversation_resumes: true,
            running_tabs: dux_core::working_copy::RunningTabs {
                follows: vec!["claude".to_string()],
                restartable: Vec::new(),
                left_running: Vec::new(),
            },
            restart_offer: Vec::new(),
            restart_tabs: false,
            focus: RecreateWorkingCopyFocus::Cancel,
            attached: Vec::new(),
        }
    }

    /// A key the user bound to one of the dialog's own actions keeps meaning
    /// that action while the body scrolls: `q` added to the close key closes a
    /// scrolling dialog rather than scrolling it to the end, and `j` added to
    /// the focus key moves focus rather than scrolling a row.
    #[test]
    fn a_dialog_key_the_user_bound_wins_over_scrolling_the_body() {
        let tiny = (60, 14);
        let mut app = test_app(bindings_with("close_overlay", &["esc", "q"]));
        let buf = render_at(&mut app, long_recreate_prompt(), tiny);
        let modal = app.overlay_layout.frame.get().expect("modal");
        assert!(scroll_marker(&buf, modal).is_some(), "the body scrolls");
        app.handle_key(key(KeyCode::Char('q'))).expect("key");
        assert!(
            matches!(app.prompt, PromptState::None),
            "q is the close key here, so it closes: {:?}",
            app.prompt
        );

        let mut app = test_app(bindings_with(
            "toggle_selection",
            &["h", "l", "left", "right", "tab", "shift-tab", "j"],
        ));
        render_at(&mut app, long_recreate_prompt(), tiny);
        app.handle_key(key(KeyCode::Char('j'))).expect("key");
        assert!(
            matches!(
                app.prompt,
                PromptState::ConfirmRecreateWorkingCopy {
                    focus: RecreateWorkingCopyFocus::Recreate,
                    ..
                }
            ),
            "j is a focus key here, so it moves focus: {:?}",
            app.prompt
        );
    }

    /// The error dialogs scroll the same way and yield the same way: `q` bound
    /// to close closes a reload-failed dialog whose message scrolls.
    #[test]
    fn a_dialog_key_the_user_bound_wins_over_scrolling_an_error_dialog() {
        let tiny = (60, 14);
        let mut app = test_app(bindings_with("close_overlay", &["esc", "q"]));
        let error = (1..=60)
            .map(|n| format!("line {n} of a long validation error"))
            .collect::<Vec<_>>()
            .join("\n");
        let buf = render_at(
            &mut app,
            PromptState::ConfigReloadFailed {
                error,
                recover_old_config: false,
                focus: ConfigReloadFailedFocus::Close,
                scroll: 0,
            },
            tiny,
        );
        let modal = app.overlay_layout.frame.get().expect("modal");
        assert!(scroll_marker(&buf, modal).is_some(), "the message scrolls");
        app.handle_key(key(KeyCode::Char('q'))).expect("key");
        assert!(
            !matches!(app.prompt, PromptState::ConfigReloadFailed { .. }),
            "q is the close key here, so it closes: {:?}",
            app.prompt
        );
    }

    /// The row inside the modal's border that holds `needle`, from the border's
    /// inner column to the right border.
    fn row_holding(buf: &Buffer, modal: Rect, needle: &str) -> String {
        (modal.y + 1..modal.bottom() - 1)
            .map(|y| row_text(buf, y, modal.x + 1, modal.right() - 1))
            .find(|row| row.contains(needle))
            .unwrap_or_else(|| panic!("no row holds {needle:?}:\n{}", screen(buf)))
    }

    /// The reload-failed dialog's lead line is one column too wide for its body,
    /// so its last word wraps; that row starts one column in, as the line does,
    /// and not against the border.
    #[test]
    fn a_wrapped_line_of_the_error_dialog_keeps_its_left_padding() {
        let mut app = test_app(default_bindings());
        let buf = render_at(
            &mut app,
            PromptState::ConfigReloadFailed {
                error: "bad".to_string(),
                recover_old_config: false,
                focus: ConfigReloadFailedFocus::Close,
                scroll: 0,
            },
            (100, 30),
        );
        let modal = app.overlay_layout.frame.get().expect("modal");
        let row = row_holding(&buf, modal, "kept.");
        assert!(
            row.starts_with(" kept."),
            "the wrapped word keeps the body's padding: {row:?}"
        );
    }

    /// A Project info value too long for its row wraps onto a row that starts one
    /// column in, as the first row does.
    #[test]
    fn a_wrapped_value_of_project_info_keeps_its_left_padding() {
        let mut app = test_app(default_bindings());
        let buf = render_at(
            &mut app,
            PromptState::ProjectInfo(crate::app::ProjectInfoPrompt {
                project_name: "demo".to_string(),
                rows: vec![crate::app::ProjectInfoRow {
                    label: "Path",
                    value: "z".repeat(120),
                    is_name: false,
                }],
                return_to: None,
            }),
            (100, 30),
        );
        let modal = app.overlay_layout.frame.get().expect("modal");
        let rows: Vec<String> = (modal.y + 1..modal.bottom() - 1)
            .map(|y| row_text(&buf, y, modal.x + 1, modal.right() - 1))
            .filter(|row| row.contains('z'))
            .collect();
        assert!(rows.len() >= 2, "the value wrapped: {rows:?}");
        assert!(
            rows[1].starts_with(" z"),
            "the wrapped row keeps the body's padding: {:?}",
            rows[1]
        );
    }

    /// Scrolled to the end, closed and opened again in one batch of input with
    /// no frame drawn between: the reopened dialog starts at the top.
    #[test]
    fn a_scroll_offset_is_forgotten_when_the_dialog_closes_without_a_draw() {
        let tiny = (60, 14);
        let mut app = test_app(default_bindings());
        let top = render_at(&mut app, long_recreate_prompt(), tiny);
        let modal = app.overlay_layout.frame.get().expect("modal");
        let first_row = row_text(&top, modal.y + 1, modal.x + 1, modal.right() - 1);

        app.handle_key(key(KeyCode::End))
            .expect("scroll to the end");
        app.handle_key(key(KeyCode::Esc)).expect("close");
        assert!(matches!(app.prompt, PromptState::None));
        let reopened = render_at(&mut app, long_recreate_prompt(), tiny);
        assert_eq!(
            row_text(&reopened, modal.y + 1, modal.x + 1, modal.right() - 1),
            first_row,
            "{}",
            screen(&reopened)
        );
    }

    /// A different dialog that happens to share a title never inherits
    /// another's offset: the offset is keyed by which dialog it is.
    #[test]
    fn a_scroll_offset_belongs_to_the_dialog_not_its_title() {
        let (first, second) = (
            ConfirmBodyScroll::painted(
                ConfirmOwner::new(&PromptState::None, "Same"),
                ScrollViewRender {
                    offset: 5,
                    viewport: 3,
                    total: 20,
                },
            ),
            ConfirmOwner::new(
                &PromptState::ConfirmQuit {
                    agent_count: 1,
                    terminal_count: 0,
                    attached: Vec::new(),
                    focus: ConfirmFocus::Cancel,
                },
                "Same",
            ),
        );
        assert_eq!(first.offset_for(second), 0);
    }

    /// The checkbox rects and button rects a Confirm dialog published.
    fn published_controls(layout: &OverlayMouseLayout) -> Vec<Rect> {
        use OverlayMouseLayout as L;
        let mut rects: Vec<Rect> = confirm_buttons(layout).into_iter().flatten().collect();
        match layout {
            L::ConfirmDeleteAgent {
                checkbox,
                branch_checkbox,
                ..
            } => rects.extend(checkbox.iter().chain(branch_checkbox).map(|c| c.rect)),
            L::ConfirmDeleteWorktree { checkbox, .. }
            | L::ConfirmDeleteLeftoverFolder { checkbox, .. }
            | L::ConfirmRecreateWorkingCopy { checkbox, .. }
            | L::ConfirmNonDefaultBranch { checkbox, .. } => {
                rects.extend(checkbox.iter().map(|c| c.rect));
            }
            L::ConfigReloadFailed { checkbox, .. } => rects.push(checkbox.rect),
            _ => {}
        }
        rects
    }

    /// No Confirm dialog panics on a tiny screen, and whatever it publishes
    /// stays on the screen: every checkbox and button is clipped to the frame
    /// rather than drawn past the buffer's edge.
    #[test]
    fn every_confirm_dialog_survives_a_tiny_screen() {
        let mut app = test_app(default_bindings());
        let mut sizes: Vec<(u16, u16)> = (1..=20)
            .flat_map(|width| (1..=12).map(move |height| (width, height)))
            .collect();
        sizes.extend([(45, 2), (30, 3), (20, 6), (35, 12)]);
        for (name, prompt) in confirm_dialogs(&app) {
            for &(width, height) in &sizes {
                let outcome = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                    render_at(&mut app, prompt.clone(), (width, height));
                }));
                assert!(outcome.is_ok(), "{name} panicked at {width}x{height}");
                let screen = Rect::new(0, 0, width, height);
                for rect in published_controls(&app.overlay_layout.active) {
                    assert_eq!(
                        rect.intersection(screen),
                        rect,
                        "{name} at {width}x{height} published {rect:?} past the screen"
                    );
                }
            }
        }
    }

    /// On a short screen the prose gives up rows first. Below the dialog's
    /// minimum everything is clipped inside the frame: no published control
    /// reaches past the dialog's border and no two of them overlap.
    #[test]
    fn a_short_screen_clips_the_body_first_and_never_overlaps_the_controls() {
        let mut app = test_app(default_bindings());
        let mut failures = Vec::new();
        for (name, prompt) in confirm_dialogs(&app) {
            for height in 6..=10 {
                let buf = render_at(&mut app, prompt.clone(), (80, height));
                let modal = app.overlay_layout.frame.get().expect("modal");
                let inner = Rect::new(
                    modal.x + 1,
                    modal.y + 1,
                    modal.width.saturating_sub(2),
                    modal.height.saturating_sub(2),
                );
                let rects: Vec<Rect> = published_controls(&app.overlay_layout.active)
                    .into_iter()
                    .filter(|rect| rect.area() > 0)
                    .collect();
                for rect in &rects {
                    if rect.intersection(inner) != *rect {
                        failures.push(format!(
                            "{name} at 80x{height}: {rect:?} reaches past the frame {modal:?}\n{}",
                            screen(&buf)
                        ));
                    }
                }
                for (i, a) in rects.iter().enumerate() {
                    for b in &rects[i + 1..] {
                        if a.intersects(*b) {
                            failures.push(format!(
                                "{name} at 80x{height}: {a:?} overlaps {b:?}\n{}",
                                screen(&buf)
                            ));
                        }
                    }
                }
            }
        }
        assert!(failures.is_empty(), "{}", failures.join("\n\n"));
    }

    /// A checkbox dialog on a screen just tall enough for its controls keeps
    /// the blank row between its checkbox and its buttons and shows both
    /// buttons whole: the prose scrolls in the one row left to it.
    #[test]
    fn a_checkbox_dialog_keeps_its_spacer_and_whole_buttons_at_its_minimum() {
        let mut app = test_app(default_bindings());
        let prompt = every_prompt(&app)
            .into_iter()
            .find(|(name, _)| *name == "ConfirmDeleteWorktree")
            .expect("fixture")
            .1;
        // Border, one row of prose, gap, one-row checkbox, spacer, buttons,
        // border.
        let buf = render_at(&mut app, prompt, (80, 10));
        let layout = app.overlay_layout.active;
        let OverlayMouseLayout::ConfirmDeleteWorktree {
            cancel_button,
            checkbox: Some(checkbox),
            ..
        } = layout
        else {
            panic!("a delete-worktree layout with its checkbox: {layout:?}");
        };
        assert_eq!(cancel_button.height, 3, "{}", screen(&buf));
        assert_eq!(
            cancel_button.y,
            checkbox.rect.bottom() + 1,
            "one blank row between the checkbox and the buttons:\n{}",
            screen(&buf)
        );
    }

    /// The recreate confirmation under a running Claude, two Codex tabs and a
    /// Copilot tab: the restart is offered for the Codex tabs, ticked.
    fn restart_prompt() -> PromptState {
        PromptState::ConfirmRecreateWorkingCopy {
            session_id: "s1".to_string(),
            worktree_path: std::path::PathBuf::from("/tmp/worktrees/repo/feat"),
            branch_name: "feat".to_string(),
            source_branch: "main".to_string(),
            conversation_resumes: true,
            running_tabs: dux_core::working_copy::RunningTabs {
                follows: vec!["claude".to_string()],
                restartable: vec!["codex".to_string(), "codex".to_string()],
                left_running: vec!["copilot".to_string()],
            },
            restart_offer: vec!["codex".to_string(), "codex".to_string()],
            restart_tabs: true,
            focus: RecreateWorkingCopyFocus::Cancel,
            attached: Vec::new(),
        }
    }

    fn restart_state(app: &App) -> (bool, RecreateWorkingCopyFocus) {
        match &app.prompt {
            PromptState::ConfirmRecreateWorkingCopy {
                restart_tabs,
                focus,
                ..
            } => (*restart_tabs, *focus),
            other => panic!("the recreate dialog closed: {other:?}"),
        }
    }

    /// The restart checkbox renders with its label, ticked; movement keys move
    /// focus Cancel, Recreate, checkbox and round again, and activating the
    /// focused box toggles it without confirming the dialog.
    #[test]
    fn the_recreate_restart_checkbox_is_a_focus_stop_that_toggles() {
        let mut app = test_app(default_bindings());
        let buf = render_at(&mut app, restart_prompt(), ROOMY);
        let text = screen(&buf);
        assert!(text.contains("Restart the"), "{text}");
        assert!(text.contains("tabs so they continue in the new"), "{text}");
        assert!(
            matches!(
                app.overlay_layout.active,
                OverlayMouseLayout::ConfirmRecreateWorkingCopy {
                    checkbox: Some(_),
                    ..
                }
            ),
            "the checkbox publishes its click target"
        );
        assert_eq!(
            restart_state(&app),
            (true, RecreateWorkingCopyFocus::Cancel),
            "ticked by default, Cancel focused"
        );

        app.handle_key(key(KeyCode::Tab)).expect("key");
        assert_eq!(restart_state(&app).1, RecreateWorkingCopyFocus::Recreate);
        app.handle_key(key(KeyCode::Tab)).expect("key");
        assert_eq!(
            restart_state(&app).1,
            RecreateWorkingCopyFocus::RestartCheckbox
        );
        app.handle_key(key(KeyCode::Char(' '))).expect("key");
        assert_eq!(
            restart_state(&app),
            (false, RecreateWorkingCopyFocus::RestartCheckbox),
            "activating the box toggles it and leaves the dialog open"
        );
        app.handle_key(key(KeyCode::Tab)).expect("key");
        assert_eq!(
            restart_state(&app).1,
            RecreateWorkingCopyFocus::Cancel,
            "and the ring wraps"
        );
    }

    /// A click on the box toggles it and moves focus there.
    #[test]
    fn a_click_on_the_recreate_restart_checkbox_toggles_it() {
        let mut app = test_app(default_bindings());
        render_at(&mut app, restart_prompt(), ROOMY);
        let OverlayMouseLayout::ConfirmRecreateWorkingCopy {
            checkbox: Some(checkbox),
            ..
        } = app.overlay_layout.active
        else {
            panic!("the checkbox publishes its click target")
        };
        click(&mut app, checkbox.rect.x + 1, checkbox.rect.y);
        assert_eq!(
            restart_state(&app),
            (false, RecreateWorkingCopyFocus::RestartCheckbox)
        );
    }

    /// With nothing to restart there is no box, and focus has two stops.
    #[test]
    fn the_recreate_dialog_without_a_restart_has_no_checkbox_stop() {
        let mut app = test_app(default_bindings());
        let mut prompt = restart_prompt();
        if let PromptState::ConfirmRecreateWorkingCopy {
            restart_offer,
            restart_tabs,
            ..
        } = &mut prompt
        {
            restart_offer.clear();
            *restart_tabs = false;
        }
        let buf = render_at(&mut app, prompt, ROOMY);
        assert!(!screen(&buf).contains("Restart the"), "{}", screen(&buf));
        assert!(matches!(
            app.overlay_layout.active,
            OverlayMouseLayout::ConfirmRecreateWorkingCopy { checkbox: None, .. }
        ));
        app.handle_key(key(KeyCode::Tab)).expect("key");
        app.handle_key(key(KeyCode::Tab)).expect("key");
        assert_eq!(restart_state(&app).1, RecreateWorkingCopyFocus::Cancel);
    }

    fn install_confirm_delete_overlay(app: &mut App) {
        app.overlay_layout.active = OverlayMouseLayout::ConfirmDeleteAgent {
            branch_checkbox: None,
            other_branches_checkbox: None,
            cancel_button: Rect::new(34, 10, 16, 3),
            delete_button: Rect::new(52, 10, 16, 3),
            checkbox: Some(OverlayCheckbox {
                id: OverlayCheckboxId::DeleteAgentWorktree,
                rect: Rect::new(24, 7, 44, 1),
            }),
        };
    }

    fn install_confirm_quit_overlay(app: &mut App) {
        app.overlay_layout.active = OverlayMouseLayout::ConfirmQuit {
            cancel_button: Rect::new(34, 10, 16, 3),
            quit_button: Rect::new(52, 10, 16, 3),
        };
    }

    fn install_confirm_discard_overlay(app: &mut App) {
        app.overlay_layout.active = OverlayMouseLayout::ConfirmDiscardFile {
            cancel_button: Rect::new(34, 10, 16, 3),
            discard_button: Rect::new(52, 10, 16, 3),
        };
    }

    #[test]
    fn confirm_kill_cancel_restores_selection_modal_state() {
        let mut app = test_app(default_bindings());
        let selected_id = RuntimeTargetId::Agent("session-1".to_string());
        let previous = KillRunningPrompt {
            runtimes: vec![sample_runtime(
                selected_id.clone(),
                KillableRuntimeKind::Agent,
                "agent-branch",
                "demo / codex / agent-branch",
            )],
            list: SearchableList {
                filter: TextInput::with_text("agent".to_string()),
                searching: false,
                selected: 0,
            },
            selected_ids: std::iter::once(selected_id).collect(),
            focus: KillRunningFocus::Footer(KillRunningFooterAction::Selected),
        };
        app.prompt = PromptState::ConfirmKillRunning(ConfirmKillRunningPrompt {
            attached: Vec::new(),
            previous: previous.clone(),
            action: KillRunningAction::Selected,
            target_ids: vec![RuntimeTargetId::Agent("session-1".to_string())],
            focus: ConfirmFocus::Cancel,
        });

        app.resolve_confirm_kill_running(ConfirmAnswer::Cancel);

        match &app.prompt {
            PromptState::KillRunning(prompt) => {
                assert_eq!(prompt.list.filter.text, previous.list.filter.text);
                assert_eq!(prompt.selected_ids, previous.selected_ids);
                assert_eq!(prompt.focus, previous.focus);
            }
            other => panic!("expected restored kill-running prompt, got {other:?}"),
        }
    }

    #[test]
    fn kill_selected_removes_running_targets_and_resets_terminal_surface() {
        let mut app = test_app(default_bindings());
        let worktree = std::path::Path::new(
            app.engine.sessions[0]
                .managed_worktree()
                .expect("managed test session"),
        );
        let args = vec!["-c".to_string(), "sleep 5".to_string()];
        app.engine.providers.insert(
            TabId::new("session-1-slot"),
            PtyClient::spawn("/bin/sh", &args, worktree, 24, 80, 1_000).expect("spawn agent"),
        );
        app.engine.companion_terminals.insert(
            "term-1".to_string(),
            crate::app::CompanionTerminal {
                owner: dux_core::model::TerminalOwner::Session(app.engine.sessions[0].id.clone()),
                label: "shell".to_string(),
                foreground_cmd: None,
                client: PtyClient::spawn("/bin/sh", &args, worktree, 24, 80, 1_000)
                    .expect("spawn terminal"),
                sort_order: 1,
                created_at: chrono::Utc::now(),
            },
        );
        app.active_terminal_id = Some("term-1".to_string());
        app.session_surface = SessionSurface::Terminal;
        app.input_target = InputTarget::None;
        app.fullscreen_overlay = FullscreenOverlay::Terminal;

        let open = |app: &mut App| {
            app.prompt = PromptState::KillRunning(KillRunningPrompt {
                runtimes: app.running_runtime_snapshot(),
                list: SearchableList::new(),
                selected_ids: [
                    RuntimeTargetId::Agent("session-1".to_string()),
                    RuntimeTargetId::Terminal("term-1".to_string()),
                ]
                .into_iter()
                .collect(),
                focus: KillRunningFocus::Footer(KillRunningFooterAction::Selected),
            });
            app.open_confirm_kill_running_action(KillRunningAction::Selected);
        };

        // Refused while a browser that was looking at one of the targets has
        // just lost its connection: the
        // confirmation stays open naming who, with focus back on Cancel, and
        // nothing is stopped.
        let session_id = app.engine.sessions[0].id.clone();
        crate::app::test_support::lost_while_looking_from_a_browser(&app, "term-1", &session_id);
        open(&mut app);
        app.resolve_confirm_kill_running(ConfirmAnswer::Confirm);
        match &app.prompt {
            PromptState::ConfirmKillRunning(confirm) => {
                assert_eq!(confirm.attached.len(), 1);
                assert_eq!(confirm.attached[0].address.as_deref(), Some("10.0.0.7"));
                assert_eq!(confirm.focus, ConfirmFocus::Cancel);
            }
            other => panic!("the kill confirmation stays open, got {other:?}"),
        }
        assert!(!app.engine.providers.is_empty());
        assert!(!app.engine.companion_terminals.is_empty());

        // Confirming again kills them over the browser.
        app.resolve_confirm_kill_running(ConfirmAnswer::Confirm);

        assert!(app.engine.providers.is_empty());
        assert!(app.engine.companion_terminals.is_empty());
        assert_eq!(app.session_surface, SessionSurface::Agent);
        assert_eq!(app.fullscreen_overlay, FullscreenOverlay::None);
        assert!(matches!(app.prompt, PromptState::None));
    }

    #[test]
    fn kill_selected_warns_when_targets_are_already_gone() {
        let mut app = test_app(default_bindings());
        app.prompt = PromptState::ConfirmKillRunning(ConfirmKillRunningPrompt {
            attached: Vec::new(),
            previous: KillRunningPrompt {
                runtimes: vec![sample_runtime(
                    RuntimeTargetId::Agent("session-1".to_string()),
                    KillableRuntimeKind::Agent,
                    "agent-branch",
                    "demo / codex / agent-branch",
                )],
                list: SearchableList::new(),
                selected_ids: std::iter::once(RuntimeTargetId::Agent("session-1".to_string()))
                    .collect(),
                focus: KillRunningFocus::Footer(KillRunningFooterAction::Selected),
            },
            action: KillRunningAction::Selected,
            target_ids: vec![RuntimeTargetId::Agent("session-1".to_string())],
            focus: ConfirmFocus::Confirm,
        });

        app.resolve_confirm_kill_running(ConfirmAnswer::Confirm);

        assert_eq!(app.status.tone(), crate::statusline::StatusTone::Warning);
        assert!(app.status.text().contains("already gone"));
    }

    /// Two tabs of one agent are one agent to kill: the result sentence counts
    /// the agent once, as the confirmation before it did.
    #[test]
    fn killing_two_tabs_of_one_agent_counts_the_agent_once() {
        let mut app = test_app(default_bindings());
        let session_id = app.engine.sessions[0].id.clone();
        let slot_tab = app.engine.sessions[0].slot_tab_id().to_string();
        let worktree = std::path::PathBuf::from(
            &app.engine.sessions[0]
                .managed_worktree()
                .expect("managed test session"),
        );
        app.engine
            .providers
            .insert(TabId::new(slot_tab), spawn_test_provider(&worktree));
        insert_extra_tab(&mut app, &session_id, "tab-1");
        app.engine
            .providers
            .insert(TabId::new("tab-1"), spawn_test_provider(&worktree));

        let targets = vec![
            RuntimeTargetId::Agent(session_id.clone()),
            RuntimeTargetId::Tab("tab-1".to_string()),
        ];
        app.prompt = PromptState::ConfirmKillRunning(ConfirmKillRunningPrompt {
            attached: Vec::new(),
            previous: KillRunningPrompt {
                runtimes: Vec::new(),
                list: SearchableList::new(),
                selected_ids: targets.iter().cloned().collect(),
                focus: KillRunningFocus::Footer(KillRunningFooterAction::Selected),
            },
            action: KillRunningAction::Selected,
            target_ids: targets,
            focus: ConfirmFocus::Confirm,
        });

        app.resolve_confirm_kill_running(ConfirmAnswer::Confirm);

        assert_eq!(
            app.status.text(),
            "Killed 1 agent. In-progress CLI work was stopped, but the worktree files are \
             still available for review or relaunch."
        );
    }

    #[test]
    fn prompt_mouse_down_on_checkbox_still_fires_on_down() {
        // Non-button targets (text inputs, list rows, checkboxes) keep their
        // on-Down behavior so users get immediate feedback for cursor moves and
        // toggles.
        let mut app = test_app(default_bindings());
        app.prompt = delete_agent_prompt_for_fixture_session(&app);
        install_confirm_delete_overlay(&mut app);

        // Click the checkbox at (30, 7): install_confirm_delete_overlay
        // places the checkbox at (24, 7, 44, 1).
        app.handle_mouse(mouse(MouseEventKind::Down(MouseButton::Left), 30, 7));

        match &app.prompt {
            PromptState::ConfirmDeleteAgent {
                offer: crate::app::DeleteBranchOffer::Pending,
                delete_branch: Some(false),
                delete_worktree,
                ..
            } => {
                assert!(*delete_worktree, "checkbox toggles on mouse-down");
            }
            other => panic!("expected delete prompt, got {other:?}"),
        }
        assert_eq!(app.pressed_button, None);
    }

    #[test]
    fn mouse_click_quit_dialog_buttons_cancel_or_exit() {
        let mut app = test_app(default_bindings());
        app.prompt = PromptState::ConfirmQuit {
            agent_count: 1,
            terminal_count: 0,
            attached: Vec::new(),
            focus: ConfirmFocus::Cancel,
        };
        install_confirm_quit_overlay(&mut app);
        app.handle_mouse(mouse(MouseEventKind::Down(MouseButton::Left), 35, 10));
        let should_quit = app.handle_mouse(mouse(MouseEventKind::Up(MouseButton::Left), 35, 10));
        assert!(!should_quit);
        assert!(matches!(app.prompt, PromptState::None));

        let mut app = test_app(default_bindings());
        app.prompt = PromptState::ConfirmQuit {
            agent_count: 1,
            terminal_count: 0,
            attached: Vec::new(),
            focus: ConfirmFocus::Confirm,
        };
        install_confirm_quit_overlay(&mut app);
        app.handle_mouse(mouse(MouseEventKind::Down(MouseButton::Left), 53, 10));
        let should_quit = app.handle_mouse(mouse(MouseEventKind::Up(MouseButton::Left), 53, 10));
        assert!(should_quit);
        assert!(matches!(app.prompt, PromptState::None));
    }

    #[test]
    fn shift_tab_toggles_confirm_quit_selection() {
        let mut app = test_app(default_bindings());
        app.prompt = PromptState::ConfirmQuit {
            agent_count: 1,
            terminal_count: 0,
            attached: Vec::new(),
            focus: ConfirmFocus::Cancel,
        };

        app.handle_key(KeyEvent::new(KeyCode::BackTab, KeyModifiers::SHIFT))
            .unwrap();

        match app.prompt {
            PromptState::ConfirmQuit { focus, .. } => assert_eq!(
                focus,
                ConfirmFocus::Confirm,
                "Shift-Tab should move focus to Quit"
            ),
            other => panic!("expected quit confirmation, got {other:?}"),
        }
    }

    #[test]
    fn quit_prompt_counts_running_companion_terminals_and_agents() {
        let mut app = test_app(default_bindings());
        let worktree = std::path::Path::new(
            app.engine.sessions[0]
                .managed_worktree()
                .expect("managed test session"),
        );
        let (command, args) = ("/bin/sh", vec!["-c".to_string(), "sleep 5".to_string()]);
        let provider =
            PtyClient::spawn(command, &args, worktree, 24, 80, 1_000).expect("spawn test agent");
        let session_id = app.engine.sessions[0].id.clone();
        let slot_tab = app.engine.sessions[0].slot_tab_id().to_string();
        app.engine
            .providers
            .insert(TabId::new(slot_tab.clone()), provider);
        // Insert a companion terminal to simulate a running terminal.
        let term_client =
            PtyClient::spawn(command, &args, worktree, 24, 80, 1_000).expect("spawn test terminal");
        app.engine.companion_terminals.insert(
            "term-test".to_string(),
            crate::app::CompanionTerminal {
                owner: dux_core::model::TerminalOwner::Session(session_id),
                label: "test".to_string(),
                foreground_cmd: None,
                client: term_client,
                sort_order: 1,
                created_at: chrono::Utc::now(),
            },
        );

        crate::app::test_support::lost_while_looking_from_a_browser(&app, &slot_tab, "s-any");

        let should_quit = app
            .handle_key(KeyEvent::new(KeyCode::Char('q'), KeyModifiers::NONE))
            .expect("handle quit");

        assert!(!should_quit);
        match &app.prompt {
            PromptState::ConfirmQuit {
                agent_count,
                terminal_count,
                attached,
                ..
            } => {
                assert_eq!(*agent_count, 1);
                assert_eq!(*terminal_count, 1);
                assert_eq!(attached.len(), 1, "the browser in the way is named");
                assert_eq!(attached[0].address.as_deref(), Some("10.0.0.7"));
            }
            _ => panic!("expected quit confirmation"),
        }

        // Another device comes into the way behind the open dialog: confirming
        // asks again, naming both, and quits only once nobody new is in the way.
        app.engine.attachments.register(
            "second-browser",
            dux_core::attachments::ConnectionFacts {
                surface: dux_core::attachments::Surface::Browser,
                device: Some("Safari".to_string()),
                address: Some("10.0.0.8".parse().unwrap()),
                verified: false,
                events: true,
                browser: None,
            },
            None,
        );
        crate::app::test_support::lose_a_driver(
            &app,
            "second-browser",
            dux_core::attachments::Target {
                kind: dux_core::attachments::TargetKind::Tab,
                id: slot_tab.clone(),
                agent: None,
            },
        );
        if let PromptState::ConfirmQuit { focus, .. } = &mut app.prompt {
            *focus = ConfirmFocus::Confirm;
        }
        assert!(
            !app.resolve_confirm_quit(ConfirmAnswer::Confirm),
            "asked again"
        );
        match &app.prompt {
            PromptState::ConfirmQuit {
                attached, focus, ..
            } => {
                assert_eq!(attached.len(), 2);
                assert_eq!(*focus, ConfirmFocus::Cancel, "focus is back on Cancel");
            }
            _ => panic!("the quit confirmation stays open"),
        }
        assert!(
            app.resolve_confirm_quit(ConfirmAnswer::Confirm),
            "nobody new since"
        );
    }

    #[test]
    fn mouse_click_discard_dialog_button_discards_changes() {
        let mut app = test_app(default_bindings());
        install_mouse_layout(&mut app);
        init_git_repo_with_modified_file(
            &app,
            "src/main.rs",
            "fn main() {}\n",
            "fn main() { println!(\"hi\"); }\n",
        );
        app.selected_left = 1;
        app.engine.unstaged_files = vec![changed_file("src/main.rs", "M", 1, 1)];
        app.prompt = PromptState::ConfirmDiscardFile {
            file_path: "src/main.rs".to_string(),
            kind: dux_core::model::ChangedFileKind::File,
            plain_folder: false,
            fate: crate::app::DiscardFileFate::Restore,
            focus: ConfirmFocus::Confirm,
        };
        install_confirm_discard_overlay(&mut app);

        // Down+Up at the same coordinates fires the button action.
        app.handle_mouse(mouse(MouseEventKind::Down(MouseButton::Left), 53, 10));
        app.handle_mouse(mouse(MouseEventKind::Up(MouseButton::Left), 53, 10));

        assert!(matches!(app.prompt, PromptState::None));
        // The discard runs on a worker; its final replaces the busy.
        drain_until(&mut app, "busy status to settle", |app| {
            app.status.tone() != crate::statusline::StatusTone::Busy
        });
        let contents = std::fs::read_to_string(
            PathBuf::from(
                &app.engine.sessions[0]
                    .managed_worktree()
                    .expect("managed test session"),
            )
            .join("src/main.rs"),
        )
        .expect("discarded file");
        assert_eq!(contents, "fn main() {}\n");
    }

    #[test]
    fn mouse_click_delete_dialog_cancel_button_closes_prompt() {
        let mut app = test_app(default_bindings());
        app.prompt = delete_agent_prompt_for_fixture_session(&app);
        install_confirm_delete_overlay(&mut app);

        // Down+Up at the same coordinates fires the Cancel button.
        app.handle_mouse(mouse(MouseEventKind::Down(MouseButton::Left), 35, 10));
        app.handle_mouse(mouse(MouseEventKind::Up(MouseButton::Left), 35, 10));

        assert!(matches!(app.prompt, PromptState::None));
    }

    #[test]
    fn mouse_click_delete_dialog_checkbox_toggles_delete_worktree() {
        let mut app = test_app(default_bindings());
        app.prompt = delete_agent_prompt_for_fixture_session(&app);
        install_confirm_delete_overlay(&mut app);

        app.handle_mouse(mouse(MouseEventKind::Down(MouseButton::Left), 30, 7));

        match &app.prompt {
            PromptState::ConfirmDeleteAgent {
                offer: crate::app::DeleteBranchOffer::Pending,
                delete_branch: Some(false),
                delete_worktree,
                focus,
                ..
            } => {
                assert!(*delete_worktree);
                assert_eq!(*focus, DeleteAgentFocus::WorktreeCheckbox);
            }
            other => panic!("expected delete prompt, got {other:?}"),
        }
    }

    #[test]
    fn delete_agent_dialog_spaces_checkbox_from_buttons() {
        use ratatui::Terminal;
        use ratatui::backend::TestBackend;

        let mut app = test_app(default_bindings());
        app.prompt = delete_agent_prompt_for_fixture_session(&app);

        let backend = TestBackend::new(120, 24);
        let mut terminal = Terminal::new(backend).expect("terminal");
        terminal
            .draw(|frame| app.render(frame))
            .expect("render frame");

        let (checkbox, cancel_button) = match app.overlay_layout.active {
            OverlayMouseLayout::ConfirmDeleteAgent {
                branch_checkbox: None,
                other_branches_checkbox: None,
                checkbox: Some(checkbox),
                cancel_button,
                ..
            } => (checkbox.rect, cancel_button),
            other => panic!("expected delete-agent overlay layout, got {other:?}"),
        };
        let spacer_y = checkbox.y + checkbox.height;

        assert_eq!(
            cancel_button.y,
            spacer_y + 1,
            "buttons should start one blank row below the checkbox"
        );
        assert_eq!(
            terminal
                .backend()
                .buffer()
                .cell((cancel_button.x, spacer_y))
                .expect("spacer cell")
                .symbol(),
            " ",
            "expected blank space between checkbox and buttons"
        );
    }

    /// What git answers about an agent on `develop`, made by `origin`, that
    /// was also on each of `others` (all made by `others_origin`).
    fn branch_offer(
        origin: dux_core::branch_history::BranchOrigin,
        others: &[&str],
        others_origin: dux_core::branch_history::BranchOrigin,
    ) -> dux_core::branch_history::BranchOffer {
        let offered = |name: &str, origin| dux_core::branch_history::OfferedBranch {
            name: name.to_string(),
            oid: "a".repeat(40),
            origin,
        };
        let counted = Ok(dux_core::git::UnpushedCommits {
            count: 0,
            has_remote_refs: true,
        });
        dux_core::branch_history::BranchOffer {
            current_name: "develop".to_string(),
            current: Some(offered("develop", origin)),
            current_unpushed: counted.clone(),
            others: others
                .iter()
                .map(|name| offered(name, others_origin))
                .collect(),
            others_unpushed: counted,
            both_unpushed: Ok(dux_core::git::UnpushedCommits {
                count: 0,
                has_remote_refs: true,
            }),
            newly_seen: Vec::new(),
            uncommitted_files: Ok(0),
            protected: Vec::new(),
        }
    }

    /// A delete-agent prompt on a managed agent in a chosen state.
    fn delete_agent_prompt_state(
        app: &App,
        offer: crate::app::DeleteBranchOffer,
        worktree: dux_core::engine::WorktreeOnDelete,
    ) -> PromptState {
        PromptState::ConfirmDeleteAgent {
            offer,
            attached: Vec::new(),
            session_id: app.engine.sessions[0].id.clone(),
            agent_label: "agent".to_string(),
            target: crate::app::DeleteAgentTarget::Managed {
                branch_name: "develop".to_string(),
                worktree_shared: false,
            },
            focus: DeleteAgentFocus::Cancel,
            delete_worktree: worktree == dux_core::engine::WorktreeOnDelete::Remove,
            delete_branch: None,
            delete_other_branches: None,
        }
    }

    fn delete_agent_focus(app: &App) -> DeleteAgentFocus {
        match &app.prompt {
            PromptState::ConfirmDeleteAgent { focus, .. } => *focus,
            other => panic!("expected delete-agent confirmation, got {other:?}"),
        }
    }

    fn tab_through(app: &mut App, expected: &[DeleteAgentFocus], why: &str) {
        for expected in expected {
            app.handle_key(KeyEvent::new(KeyCode::Tab, KeyModifiers::NONE))
                .unwrap();
            assert_eq!(delete_agent_focus(app), *expected, "{why}");
        }
    }

    /// A box whose loss git could not count cannot be answered: it is no focus
    /// stop, a click does not tick it, and even a branch dux made goes as a
    /// failed check, so it is kept. The other box still answers.
    #[test]
    fn a_box_git_could_not_count_is_skipped_and_its_branch_kept() {
        use DeleteAgentFocus::{Cancel, Delete, OtherBranchesCheckbox, WorktreeCheckbox};
        use dux_core::branch_history::{BranchOrigin, Unchecked};
        use dux_core::engine::WorktreeOnDelete::Remove;
        let mut offer = branch_offer(BranchOrigin::Dux, &["spike"], BranchOrigin::Dux);
        offer.current_unpushed = Err("git rev-list failed".to_string());
        let mut app = test_app(default_bindings());
        app.prompt =
            delete_agent_prompt_state(&app, crate::app::DeleteBranchOffer::answered(offer), Remove);
        tab_through(
            &mut app,
            &[Delete, WorktreeCheckbox, OtherBranchesCheckbox, Cancel],
            "the uncounted first box is no stop",
        );
        app.toggle_delete_agent_branch_box(OverlayCheckboxId::DeleteAgentBranch);
        let PromptState::ConfirmDeleteAgent {
            target,
            offer,
            delete_branch,
            delete_other_branches,
            ..
        } = &app.prompt
        else {
            panic!("expected the delete-agent confirmation");
        };
        assert_eq!(*delete_branch, None, "a click must not tick it");
        assert!(!offer.current_ticked(*delete_branch));
        let answers = target
            .branch_answers(Remove, offer, *delete_branch, *delete_other_branches)
            .expect("the boxes were on screen");
        let current = answers.current.expect("the first box answers");
        assert_eq!(current.unchecked, Some(Unchecked::Failed));
        assert!(!current.delete && current.branches.is_empty());
        let others = answers.others.expect("the second box answers");
        assert!(others.delete, "the counted box keeps its default");
        assert_eq!(others.branches.len(), 1);
    }

    /// A branch box is a focus stop only while it is painted and enabled, so
    /// the ring asks the same questions the renderer does: the worktree is
    /// going, git has answered, and (for the second box) the agent was on
    /// another branch.
    #[test]
    fn the_branch_boxes_are_focus_stops_only_while_they_are_offered() {
        use DeleteAgentFocus::{
            BranchCheckbox, Cancel, Delete, OtherBranchesCheckbox, WorktreeCheckbox,
        };
        use dux_core::branch_history::BranchOrigin;
        use dux_core::engine::WorktreeOnDelete::{Keep, Remove};
        let ready = |others: &[&str]| {
            crate::app::DeleteBranchOffer::answered(branch_offer(
                BranchOrigin::Dux,
                others,
                BranchOrigin::After,
            ))
        };
        let mut app = test_app(default_bindings());
        app.prompt = delete_agent_prompt_state(&app, ready(&["a"]), Keep);
        tab_through(
            &mut app,
            &[Delete, WorktreeCheckbox, Cancel],
            "the worktree stays",
        );

        app.prompt =
            delete_agent_prompt_state(&app, crate::app::DeleteBranchOffer::Pending, Remove);
        tab_through(
            &mut app,
            &[Delete, WorktreeCheckbox, Cancel],
            "git has not answered",
        );

        app.prompt = delete_agent_prompt_state(&app, ready(&[]), Remove);
        tab_through(
            &mut app,
            &[Delete, WorktreeCheckbox, BranchCheckbox, Cancel],
            "no other branch, no second box",
        );

        app.prompt = delete_agent_prompt_state(&app, ready(&["a"]), Remove);
        tab_through(
            &mut app,
            &[
                Delete,
                WorktreeCheckbox,
                BranchCheckbox,
                OtherBranchesCheckbox,
                Cancel,
            ],
            "both boxes",
        );
    }

    /// Space acts on the focused control, and a box starts in its default:
    /// the second box over a branch dux cannot vouch for starts unticked.
    #[test]
    fn space_toggles_the_focused_branch_box_from_its_default() {
        use dux_core::branch_history::BranchOrigin;
        let mut app = test_app(default_bindings());
        let offer = crate::app::DeleteBranchOffer::answered(branch_offer(
            BranchOrigin::Dux,
            &["visited"],
            BranchOrigin::After,
        ));
        app.prompt =
            delete_agent_prompt_state(&app, offer, dux_core::engine::WorktreeOnDelete::Remove);
        if let PromptState::ConfirmDeleteAgent { focus, .. } = &mut app.prompt {
            *focus = DeleteAgentFocus::OtherBranchesCheckbox;
        }
        app.handle_key(KeyEvent::new(KeyCode::Char(' '), KeyModifiers::NONE))
            .unwrap();
        match &app.prompt {
            PromptState::ConfirmDeleteAgent {
                delete_branch,
                delete_other_branches,
                ..
            } => {
                assert_eq!(*delete_other_branches, Some(true), "ticked from unticked");
                assert_eq!(*delete_branch, None, "the first box is untouched");
            }
            other => panic!("expected delete-agent confirmation, got {other:?}"),
        }
    }

    /// What the dialog sends: each ticked box pins exactly the branches it
    /// named, an unticked one pins nothing, and a dialog git has not answered
    /// yet says so for both boxes rather than falling back to a default.
    #[test]
    fn the_delete_dialog_sends_pinned_answers_and_fails_closed() {
        use dux_core::branch_history::{BoxWire, BranchOrigin, Unchecked};
        let target = crate::app::DeleteAgentTarget::Managed {
            branch_name: "develop".to_string(),
            worktree_shared: false,
        };
        let remove = dux_core::engine::WorktreeOnDelete::Remove;
        let offer = crate::app::DeleteBranchOffer::answered(branch_offer(
            BranchOrigin::Dux,
            &["visited"],
            BranchOrigin::After,
        ));
        let answers = target.branch_answers(remove, &offer, None, None).unwrap();
        let current = answers.current.unwrap();
        assert!(current.delete);
        assert_eq!(current.branches[0].name, "develop");
        assert_eq!(
            answers.others.unwrap(),
            BoxWire {
                delete: false,
                branches: Vec::new(),
                unchecked: None,
                offered: vec!["visited".to_string()],
            },
            "dux cannot vouch for a branch made after the agent"
        );
        let answers = target
            .branch_answers(remove, &offer, None, Some(true))
            .unwrap();
        assert_eq!(answers.others.unwrap().branches[0].name, "visited");

        let pending = target
            .branch_answers(
                remove,
                &crate::app::DeleteBranchOffer::Pending,
                Some(true),
                None,
            )
            .unwrap();
        for answer in [pending.current.unwrap(), pending.others.unwrap()] {
            assert_eq!(answer.unchecked, Some(Unchecked::Pending));
            assert_eq!(answer.branches, Vec::new());
        }
        assert_eq!(
            target.branch_answers(dux_core::engine::WorktreeOnDelete::Keep, &offer, None, None),
            None,
            "with the worktree kept no box was on screen, so nothing was asked"
        );

        // A box the dialog does not show says so, the same value the web
        // sends: nothing it would have covered is deleted.
        let not_offered = BoxWire {
            unchecked: Some(Unchecked::NotOffered),
            ..BoxWire::default()
        };
        let lone = crate::app::DeleteBranchOffer::answered(branch_offer(
            BranchOrigin::Dux,
            &[],
            BranchOrigin::After,
        ));
        let answers = target.branch_answers(remove, &lone, None, None).unwrap();
        assert_eq!(answers.others, Some(not_offered.clone()));
        let mut own = branch_offer(BranchOrigin::Dux, &["visited"], BranchOrigin::After);
        own.current = None;
        own.protected = vec!["develop".to_string()];
        let answers = target
            .branch_answers(
                remove,
                &crate::app::DeleteBranchOffer::answered(own),
                None,
                None,
            )
            .unwrap();
        assert_eq!(
            answers.current,
            Some(not_offered),
            "the project's own branch is offered in no box, not a failed check"
        );
    }

    #[test]
    fn shift_tab_moves_delete_agent_focus_backwards() {
        let mut app = test_app(default_bindings());
        app.prompt = delete_agent_prompt_for_fixture_session(&app);

        app.handle_key(KeyEvent::new(KeyCode::BackTab, KeyModifiers::SHIFT))
            .unwrap();

        match &app.prompt {
            PromptState::ConfirmDeleteAgent { focus, .. } => {
                assert_eq!(
                    *focus,
                    DeleteAgentFocus::WorktreeCheckbox,
                    "Shift-Tab should move backward from Cancel to the checkbox"
                );
            }
            other => panic!("expected delete-agent confirmation, got {other:?}"),
        }

        app.handle_key(KeyEvent::new(KeyCode::BackTab, KeyModifiers::SHIFT))
            .unwrap();

        match &app.prompt {
            PromptState::ConfirmDeleteAgent { focus, .. } => {
                assert_eq!(
                    *focus,
                    DeleteAgentFocus::Delete,
                    "Shift-Tab should continue backward from the checkbox to Delete"
                );
            }
            other => panic!("expected delete-agent confirmation, got {other:?}"),
        }
    }

    #[test]
    fn tab_with_shift_moves_delete_agent_focus_backwards() {
        let mut app = test_app(default_bindings());
        app.prompt = delete_agent_prompt_for_fixture_session(&app);

        app.handle_key(KeyEvent::new(KeyCode::Tab, KeyModifiers::SHIFT))
            .unwrap();

        match &app.prompt {
            PromptState::ConfirmDeleteAgent { focus, .. } => {
                assert_eq!(
                    *focus,
                    DeleteAgentFocus::WorktreeCheckbox,
                    "Shift-Tab delivered as Tab + Shift should move backward to the checkbox"
                );
            }
            other => panic!("expected delete-agent confirmation, got {other:?}"),
        }

        app.handle_key(KeyEvent::new(KeyCode::Tab, KeyModifiers::SHIFT))
            .unwrap();

        match &app.prompt {
            PromptState::ConfirmDeleteAgent { focus, .. } => {
                assert_eq!(
                    *focus,
                    DeleteAgentFocus::Delete,
                    "Tab + Shift should continue backward from the checkbox to Delete"
                );
            }
            other => panic!("expected delete-agent confirmation, got {other:?}"),
        }
    }

    #[test]
    fn tab_with_shift_moves_non_default_branch_focus_backwards_when_checkbox_present() {
        let mut app = test_app(default_bindings());
        app.prompt = PromptState::ConfirmNonDefaultBranch {
            add: crate::app::PendingProjectAdd {
                path: "/tmp/project".to_string(),
                name: "project".to_string(),
            },
            current_branch: "feature".to_string(),
            kind: BranchWarningKind::Known {
                default_branch: "main".to_string(),
            },
            focus: ConfirmNonDefaultBranchFocus::Cancel,
            checkout_default: true,
        };

        app.handle_key(KeyEvent::new(KeyCode::Tab, KeyModifiers::SHIFT))
            .unwrap();

        match &app.prompt {
            PromptState::ConfirmNonDefaultBranch { focus, .. } => {
                assert_eq!(
                    *focus,
                    ConfirmNonDefaultBranchFocus::Checkbox,
                    "Tab + Shift should move backward from Cancel to the checkbox"
                );
            }
            other => panic!("expected non-default-branch confirmation, got {other:?}"),
        }

        app.handle_key(KeyEvent::new(KeyCode::Tab, KeyModifiers::SHIFT))
            .unwrap();

        match &app.prompt {
            PromptState::ConfirmNonDefaultBranch { focus, .. } => {
                assert_eq!(
                    *focus,
                    ConfirmNonDefaultBranchFocus::Add,
                    "Tab + Shift should continue backward from the checkbox to Add"
                );
            }
            other => panic!("expected non-default-branch confirmation, got {other:?}"),
        }
    }

    #[test]
    fn tab_with_shift_moves_non_default_branch_focus_backwards_without_checkbox() {
        let mut app = test_app(default_bindings());
        app.prompt = PromptState::ConfirmNonDefaultBranch {
            add: crate::app::PendingProjectAdd {
                path: "/tmp/project".to_string(),
                name: "project".to_string(),
            },
            current_branch: "feature".to_string(),
            kind: BranchWarningKind::Heuristic,
            focus: ConfirmNonDefaultBranchFocus::Cancel,
            checkout_default: false,
        };

        app.handle_key(KeyEvent::new(KeyCode::Tab, KeyModifiers::SHIFT))
            .unwrap();

        match &app.prompt {
            PromptState::ConfirmNonDefaultBranch { focus, .. } => {
                assert_eq!(
                    *focus,
                    ConfirmNonDefaultBranchFocus::Add,
                    "Tab + Shift should reverse-toggle between the two buttons when no checkbox exists"
                );
            }
            other => panic!("expected non-default-branch confirmation, got {other:?}"),
        }

        app.handle_key(KeyEvent::new(KeyCode::Tab, KeyModifiers::SHIFT))
            .unwrap();

        match &app.prompt {
            PromptState::ConfirmNonDefaultBranch { focus, .. } => {
                assert_eq!(
                    *focus,
                    ConfirmNonDefaultBranchFocus::Cancel,
                    "A second Tab + Shift should cycle back to Cancel"
                );
            }
            other => panic!("expected non-default-branch confirmation, got {other:?}"),
        }
    }

    #[test]
    fn confirm_delete_terminal_removes_terminal() {
        let mut app = test_app(default_bindings());
        app.show_companion_terminal();

        assert_eq!(app.engine.companion_terminals.len(), 1);
        let terminal_id = app.active_terminal_id.clone().expect("the new terminal");

        app.prompt = PromptState::ConfirmDeleteTerminal {
            on_closing: dux_core::engine::OnClosing::Leave,
            attached: Vec::new(),
            whole_row: None,
            terminal_id: terminal_id.clone(),
            terminal_label: "test".to_string(),
            foreground_cmd: None,
            focus: ConfirmFocus::Confirm,
        };

        // Refused while a browser that was looking at it has just lost its
        // connection: the dialog stays open naming who, with focus back on
        // Cancel, and the terminal keeps running.
        let session_id = app.engine.sessions[0].id.clone();
        crate::app::test_support::lost_while_looking_from_a_browser(
            &app,
            &terminal_id,
            &session_id,
        );
        app.resolve_confirm_delete_terminal(ConfirmAnswer::Confirm);
        match &app.prompt {
            PromptState::ConfirmDeleteTerminal {
                attached, focus, ..
            } => {
                assert_eq!(attached.len(), 1);
                assert_eq!(*focus, ConfirmFocus::Cancel);
            }
            other => panic!("the close dialog stays open, got {other:?}"),
        }
        assert_eq!(app.engine.companion_terminals.len(), 1);

        // Confirming again closes it over them.
        app.resolve_confirm_delete_terminal(ConfirmAnswer::Confirm);

        assert!(
            app.engine.companion_terminals.is_empty(),
            "terminal should be removed after confirm"
        );
        assert!(matches!(app.prompt, PromptState::None));
    }

    #[test]
    fn cancel_delete_terminal_keeps_terminal() {
        let mut app = test_app(default_bindings());
        app.show_companion_terminal();

        assert_eq!(app.engine.companion_terminals.len(), 1);
        let terminal_id = app.active_terminal_id.clone().expect("the new terminal");

        app.prompt = PromptState::ConfirmDeleteTerminal {
            on_closing: dux_core::engine::OnClosing::Leave,
            attached: Vec::new(),
            whole_row: None,
            terminal_id,
            terminal_label: "test".to_string(),
            foreground_cmd: None,
            focus: ConfirmFocus::Cancel,
        };

        app.resolve_confirm_delete_terminal(ConfirmAnswer::Cancel);

        assert_eq!(
            app.engine.companion_terminals.len(),
            1,
            "terminal should remain after cancel"
        );
        assert!(matches!(app.prompt, PromptState::None));
    }

    #[test]
    fn confirm_close_extra_tab_closes_and_refocuses_the_slot_tab() {
        let mut app = test_app(default_bindings());
        let session_id = app.engine.sessions[0].id.clone();
        let worktree = std::path::PathBuf::from(
            &app.engine.sessions[0]
                .managed_worktree()
                .expect("managed test session"),
        );
        let tab_id = "tab-1".to_string();
        insert_extra_tab(&mut app, &session_id, &tab_id);
        app.engine
            .providers
            .insert(TabId::new(tab_id.clone()), spawn_test_provider(&worktree));
        app.set_focused_tab(&session_id, &tab_id);
        let prompt = || PromptState::ConfirmCloseTab {
            on_closing: dux_core::engine::OnClosing::Leave,
            attached: Vec::new(),
            session_id: session_id.clone(),
            tab_id: tab_id.clone(),
            provider_label: "Codex".to_string(),
            promoted_label: None,
            on_close: dux_core::conversation::ConversationOnClose::CliHistoryOnly,
            focus: ConfirmFocus::Confirm,
        };

        // While another surface's change holds the agent, the close is
        // refused and the line names that operation.
        app.engine
            .open_operation("op-held", dux_core::operations::OperationKind::AgentStop);
        app.engine
            .operations
            .admit(
                Some("op-held"),
                &[],
                &[dux_core::operations::Hold::exclusive(
                    dux_core::engine::InFlightKey::Agent(session_id.clone()),
                )],
            )
            .unwrap();
        app.prompt = prompt();
        app.handle_key(KeyEvent::new(KeyCode::Char(' '), KeyModifiers::NONE))
            .expect("handle close");
        assert!(
            app.status.text().contains("op-held"),
            "{}",
            app.status.text()
        );
        assert!(app.engine.agent_tabs.contains_key(TabIdRef::new(&tab_id)));
        app.engine.operations.finish(
            "op-held",
            dux_core::statusline::StatusTone::Info,
            "",
            None,
            std::time::Instant::now(),
        );

        // While a browser that was looking at the tab has just lost its
        // connection, the close is refused: the dialog stays open naming who,
        // with focus back on Cancel.
        crate::app::test_support::lost_while_looking_from_a_browser(&app, &tab_id, &session_id);
        app.prompt = prompt();
        app.handle_key(KeyEvent::new(KeyCode::Char(' '), KeyModifiers::NONE))
            .expect("handle close");
        match &app.prompt {
            PromptState::ConfirmCloseTab {
                attached, focus, ..
            } => {
                assert_eq!(attached.len(), 1);
                assert_eq!(attached[0].address.as_deref(), Some("10.0.0.7"));
                assert_eq!(*focus, ConfirmFocus::Cancel);
            }
            other => panic!("the close dialog stays open, got {other:?}"),
        }
        assert!(app.engine.agent_tabs.contains_key(TabIdRef::new(&tab_id)));

        // Moving to the override and pressing it closes the tab over them;
        // Space activates the focused button.
        app.handle_key(KeyEvent::new(KeyCode::Tab, KeyModifiers::NONE))
            .expect("move to the override");
        app.handle_key(KeyEvent::new(KeyCode::Char(' '), KeyModifiers::NONE))
            .expect("handle close");

        assert!(
            !app.engine.agent_tabs.contains_key(TabIdRef::new(&tab_id)),
            "closing an extra tab must delete its row"
        );
        assert_eq!(
            app.focused_tab_id(&session_id),
            app.engine.sessions[0].slot_tab_id().as_str(),
            "falls back to session-slot when no live sibling remains"
        );
    }

    #[test]
    fn closing_focused_tab_refocuses_live_sibling_not_dormant_main() {
        let mut app = test_app(default_bindings());
        let session_id = app.engine.sessions[0].id.clone();
        let worktree = std::path::PathBuf::from(
            &app.engine.sessions[0]
                .managed_worktree()
                .expect("managed test session"),
        );
        // The session-slot tab is dormant (no provider). Two extra tabs, both live.
        insert_extra_tab(&mut app, &session_id, "tab-1");
        app.engine
            .providers
            .insert(TabId::new("tab-1"), spawn_test_provider(&worktree));
        insert_extra_tab(&mut app, &session_id, "tab-2");
        app.engine
            .providers
            .insert(TabId::new("tab-2"), spawn_test_provider(&worktree));
        app.set_focused_tab(&session_id, "tab-1");
        app.focus = FocusPane::Center;

        app.prompt = PromptState::ConfirmCloseTab {
            on_closing: dux_core::engine::OnClosing::Leave,
            attached: Vec::new(),
            session_id: session_id.clone(),
            tab_id: "tab-1".to_string(),
            provider_label: "Codex".to_string(),
            promoted_label: None,
            on_close: dux_core::conversation::ConversationOnClose::CliHistoryOnly,
            focus: ConfirmFocus::Confirm,
        };
        app.handle_key(KeyEvent::new(KeyCode::Char(' '), KeyModifiers::NONE))
            .expect("handle close");

        assert!(!app.engine.agent_tabs.contains_key(TabIdRef::new("tab-1")));
        assert_eq!(
            app.focused_tab_id(&session_id),
            "tab-2",
            "focus should land on the live sibling, not the dormant session-slot tab"
        );
        // An extra tab's close says which tab went, once its program is gone,
        // and nothing about a successor, because the slot did not move.
        reap_until_gone(&mut app, "tab-1");
        let status = app
            .status
            .most_recent_tui()
            .map_or_default(|(_, text)| text);
        assert!(
            status.starts_with("Closed one Codex tab that was closing.")
                && !status.contains("took its place"),
            "the line names the tab that went: {status}"
        );
    }

    /// Closing a tab whose conversation dux keeps says how to get it back, with
    /// the closed tab and the command as names, as the browser's toast does.
    #[test]
    fn closing_a_used_tracked_tab_says_how_to_reopen_its_conversation() {
        let mut app = test_app(default_bindings());
        let session_id = app.engine.sessions[0].id.clone();
        insert_extra_tab(&mut app, &session_id, "tab-1");
        app.engine
            .agent_tabs
            .get_mut(TabIdRef::new("tab-1"))
            .expect("the extra tab")
            .provider = ProviderKind::new("copilot");
        app.engine.know_provider_cli_for_tests(
            "copilot",
            dux_core::known_cli::copilot::CLI,
            "1.0.127",
        );
        app.engine
            .record_tab_conversation_for_tests("tab-1", "copilot", "7890abcd");
        app.set_focused_tab(&session_id, "tab-1");
        app.prompt = PromptState::ConfirmCloseTab {
            on_closing: dux_core::engine::OnClosing::Leave,
            attached: Vec::new(),
            session_id: session_id.clone(),
            tab_id: "tab-1".to_string(),
            provider_label: "Copilot".to_string(),
            promoted_label: None,
            on_close: dux_core::conversation::ConversationOnClose::CliHistoryOnly,
            focus: ConfirmFocus::Confirm,
        };
        app.resolve_confirm_close_tab(ConfirmAnswer::Confirm);

        let (_, _, status) = app
            .status
            .most_recent_tui_status()
            .expect("the close is confirmed");
        let line = status.to_string();
        assert!(
            line.contains("Its conversation is still in Copilot; run ")
                && line.contains(" --resume=7890abcd in "),
            "{line}"
        );
        let names: Vec<String> = status
            .prose()
            .expect("built from parts")
            .segments()
            .iter()
            .filter_map(|segment| match segment {
                dux_core::prose::ProseSegment::Name { name, .. } => Some(name.clone()),
                dux_core::prose::ProseSegment::Text(_) => None,
            })
            .collect();
        assert!(
            names
                .iter()
                .any(|name| name.ends_with(" --resume=7890abcd")),
            "the command is a name: {names:?}"
        );
    }

    /// A browser that was looking only at the agent's terminal when its
    /// connection was lost is in the way of the whole row, so closing one of
    /// the agent's tabs from here is refused naming it: the dialog stays open
    /// on Cancel and the tab stays.
    #[test]
    fn closing_a_tab_is_refused_over_a_browser_that_was_looking_only_at_the_agents_terminal() {
        let mut app = test_app(default_bindings());
        let session_id = app.engine.sessions[0].id.clone();
        insert_extra_tab(&mut app, &session_id, "tab-1");
        app.selected_left = app
            .left_items()
            .iter()
            .position(|item| matches!(item, LeftItem::Session(_)))
            .expect("a session row");
        app.set_focused_tab(&session_id, "tab-1");
        crate::app::test_support::lost_while_looking_from_a_browser(&app, "term-7", &session_id);

        app.close_focused_tab_prompt();
        app.resolve_confirm_close_tab(ConfirmAnswer::Confirm);

        match &app.prompt {
            PromptState::ConfirmCloseTab {
                attached, focus, ..
            } => {
                assert_eq!(attached.len(), 1, "{attached:?}");
                assert_eq!(attached[0].address.as_deref(), Some("10.0.0.7"));
                assert_eq!(*focus, ConfirmFocus::Cancel);
            }
            other => panic!("the close dialog stays open, got {other:?}"),
        }
        assert!(app.engine.agent_tabs.contains_key(TabIdRef::new("tab-1")));
    }

    /// Confirming the close of the slot tab promotes the next tab in strip
    /// order, lands the user on it, and says so.
    #[test]
    fn confirming_the_first_tabs_close_promotes_the_next_tab_and_focuses_it() {
        let mut app = test_app(default_bindings());
        let session_id = app.engine.sessions[0].id.clone();
        let slot_tab = app.engine.sessions[0].slot_tab_id().to_string();
        let worktree = std::path::PathBuf::from(
            &app.engine.sessions[0]
                .managed_worktree()
                .expect("managed test session"),
        );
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
            .insert(TabId::new(slot_tab.clone()), spawn_test_provider(&worktree));
        app.engine
            .providers
            .insert(TabId::new("tab-1"), spawn_test_provider(&worktree));
        app.set_focused_tab(&session_id, &slot_tab);

        app.prompt = PromptState::ConfirmCloseTab {
            on_closing: dux_core::engine::OnClosing::Leave,
            attached: Vec::new(),
            session_id: session_id.clone(),
            tab_id: slot_tab.clone(),
            provider_label: "Claude".to_string(),
            promoted_label: Some("Codex".to_string()),
            on_close: dux_core::conversation::ConversationOnClose::CliHistoryOnly,
            focus: ConfirmFocus::Confirm,
        };
        app.handle_key(KeyEvent::new(KeyCode::Char(' '), KeyModifiers::NONE))
            .expect("handle close");

        assert_eq!(
            app.engine.sessions[0].slot_tab_id().as_str(),
            "tab-1",
            "the sibling took the session slot"
        );
        assert!(
            !app.engine.providers.contains_key(TabIdRef::new(&slot_tab)),
            "the closed tab's provider is gone"
        );
        assert!(
            app.engine.providers.contains_key(TabIdRef::new("tab-1")),
            "the promoted tab keeps the process it already had"
        );
        assert_eq!(
            app.focused_tab_id(&session_id),
            "tab-1",
            "focus follows the promotion"
        );
        reap_until_gone(&mut app, &slot_tab);
        let status = app
            .status
            .most_recent_tui()
            .map_or_default(|(_, text)| text);
        assert!(
            status.contains(
                "Closed the agent's first tab. Codex took its place as the agent's first tab."
            ) && status.contains("other tabs are still running"),
            "the line must name the promotion: {status}"
        );
    }

    /// Run the reaper until the closed tab `tab_id`'s program is gone, so the
    /// close's final is on the line.
    fn reap_until_gone(app: &mut App, tab_id: &str) {
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(10);
        while app.engine.closing_state(tab_id).is_some() {
            assert!(
                std::time::Instant::now() < deadline,
                "{tab_id} was never reaped"
            );
            app.drain_events();
            std::thread::sleep(std::time::Duration::from_millis(20));
        }
    }

    /// Spawn a throwaway long-lived PTY, the way the kill-running tests do.
    fn spawn_idle_pty(worktree: &std::path::Path) -> PtyClient {
        let args = vec!["-c".to_string(), "sleep 30".to_string()];
        PtyClient::spawn("/bin/sh", &args, worktree, 24, 80, 1_000).expect("spawn pty")
    }

    /// A git repository with no commits yet, so `add_project` takes the
    /// initial-commit rung. The app holds the directory's guard, so it is
    /// removed when the app drops.
    fn scratch_unborn_repo(app: &mut App) -> String {
        let dir = tempfile::tempdir().expect("tempdir");
        let path = dir.path().to_path_buf();
        app.test_scratch_dirs.push(dir);
        run_git(&path, &["init", "-b", "main"]);
        run_git(&path, &["config", "user.name", "test"]);
        run_git(&path, &["config", "user.email", "t@t"]);
        path.to_string_lossy().to_string()
    }

    /// A plain directory that is not a repository at all, held by the app the
    /// same way.
    fn scratch_plain_dir(app: &mut App) -> String {
        let dir = tempfile::tempdir().expect("tempdir");
        let path = dir.path().to_path_buf();
        app.test_scratch_dirs.push(dir);
        path.to_string_lossy().to_string()
    }

    /// Open one confirmation through the production path that opens it.
    ///
    /// This is the load-bearing half of the test below: building each
    /// `PromptState` inline with `focus: ConfirmFocus::Cancel` and asserting
    /// the focus was `Cancel` would read back the literal just written, so
    /// flipping the REAL `begin_quit` site to `ConfirmFocus::Confirm` (Enter on
    /// the quit dialog would then kill every running agent) would leave the
    /// suite green.
    #[expect(
        clippy::too_many_lines,
        reason = "one arm per confirmation, each opening it through its production path"
    )]
    fn open_two_button_confirmation(which: &str) -> App {
        let mut app = test_app(default_bindings());
        match which {
            "ConfirmDeleteTerminal" => {
                app.show_companion_terminal();
                app.confirm_close_focused_terminal();
            }
            "ConfirmCloseTab" => {
                // Only an EXTRA tab reaches this confirmation; the first tab
                // raises the un-closable warning instead.
                let session_id = app.engine.sessions[0].id.clone();
                insert_extra_tab(&mut app, &session_id, "tab-1");
                app.selected_left = app
                    .left_items()
                    .iter()
                    .position(|item| matches!(item, LeftItem::Session(_)))
                    .expect("a session row");
                app.set_focused_tab(&session_id, "tab-1");
                app.close_focused_tab_prompt();
            }
            "ConfirmQuit" => {
                let worktree = PathBuf::from(
                    &app.engine.sessions[0]
                        .managed_worktree()
                        .expect("managed test session"),
                );
                let slot_tab = app.engine.sessions[0].slot_tab_id().to_string();
                app.engine
                    .providers
                    .insert(TabId::new(slot_tab.clone()), spawn_idle_pty(&worktree));
                assert!(
                    !app.begin_quit(),
                    "a running agent must ask before quitting"
                );
            }
            "ConfirmDiscardFile" => {
                app.engine.unstaged_files = vec![changed_file("a.txt", "M", 1, 0)];
                app.right_section = RightSection::Unstaged;
                app.files_index = 0;
                app.confirm_discard_selected_file();
            }
            "ConfirmCreateInitialCommit" => {
                let repo = scratch_unborn_repo(&mut app);
                app.add_project(&repo, "Fresh".to_string());
                crate::app::test_support::finish_ui_jobs(&mut app);
            }
            "ConfirmInitRepo" => {
                let dir = scratch_plain_dir(&mut app);
                // The answer reaches only the browser that asked.
                app.open_project_browser();
                app.add_project_from_browser_path(&dir);
                crate::app::test_support::finish_ui_jobs(&mut app);
            }
            "ConfirmUseExistingBranch" => {
                let project = app.engine.projects[0].clone();
                app.prompt = PromptState::NameNewAgent {
                    request: CreateAgentRequest::NewProject {
                        project,
                        custom_name: None,
                        use_existing_branch: false,
                        pull_before_create: false,
                        copy_uncommitted_changes: false,
                        cloned: None,
                    },
                    // `main` already exists in the test repo, so the preflight
                    // takes the existing-branch rung.
                    input: TextInput::with_text("main".to_string()),
                    randomize_name: false,
                    randomized_name: None,
                    copy_changes: false,
                    uncommitted_files: None,
                    copy_start_warning: None,
                    review_copy: None,
                    focus: NameNewAgentFocus::Input,
                };
                tap(&mut app, KeyCode::Enter);
                crate::app::test_support::finish_ui_jobs(&mut app);
            }
            "ConfirmKillRunning" => {
                let worktree = PathBuf::from(
                    &app.engine.sessions[0]
                        .managed_worktree()
                        .expect("managed test session"),
                );
                let slot_tab = app.engine.sessions[0].slot_tab_id().to_string();
                app.engine
                    .providers
                    .insert(TabId::new(slot_tab.clone()), spawn_idle_pty(&worktree));
                app.open_kill_running();
                app.open_confirm_kill_running_action(KillRunningAction::Hovered);
            }
            "PendingMacroDelete" => {
                app.engine.config.macros.entries.insert(
                    "greet".to_string(),
                    crate::config::MacroEntry {
                        text: "hello".to_string(),
                        surface: crate::config::MacroSurface::Both,
                    },
                );
                app.open_edit_macros();
                let delete = app
                    .bindings
                    .first_key_reaching(Action::DeleteMacro, |_| true)
                    .expect("a delete-macro binding");
                app.handle_key(press(delete)).expect("stage the delete");
            }
            other => panic!("unknown confirmation {other}"),
        }
        app
    }

    /// The focus a confirmation is currently reporting.
    fn two_button_confirmation_focus(app: &App, which: &str) -> ConfirmFocus {
        match &app.prompt {
            PromptState::ConfirmDeleteTerminal { focus, .. }
            | PromptState::ConfirmCloseTab { focus, .. }
            | PromptState::ConfirmQuit { focus, .. }
            | PromptState::ConfirmDiscardFile { focus, .. }
            | PromptState::ConfirmCreateInitialCommit { focus, .. }
            | PromptState::ConfirmInitRepo { focus, .. }
            | PromptState::ConfirmUseExistingBranch { focus, .. } => *focus,
            PromptState::ConfirmKillRunning(prompt) => prompt.focus,
            PromptState::EditMacros {
                pending_delete: Some(pending),
                ..
            } => pending.focus,
            other => panic!("{which}: expected a confirmation, got {other:?}"),
        }
    }

    /// Every two-button confirmation OPENS with focus on the SAFE control, and
    /// the movement key moves that focus to the committing one and back.
    #[test]
    fn every_two_button_confirmation_names_its_focus_and_opens_on_cancel() {
        for which in TWO_BUTTON_CONFIRMATIONS {
            let mut app = open_two_button_confirmation(which);
            assert_eq!(
                two_button_confirmation_focus(&app, which),
                ConfirmFocus::Cancel,
                "{which}: a confirmation opens with focus on the safe control"
            );
            tap(&mut app, KeyCode::Tab);
            assert_eq!(
                two_button_confirmation_focus(&app, which),
                ConfirmFocus::Confirm,
                "{which}: the movement key moves focus onto the committing button"
            );
            tap(&mut app, KeyCode::Tab);
            assert_eq!(
                two_button_confirmation_focus(&app, which),
                ConfirmFocus::Cancel,
                "{which}: a two-control focus ring is its own inverse"
            );
        }
    }

    /// The horizontal reverse key means the same thing in every modal.
    ///
    /// Three confirmations were left behind by the focus-ring migration:
    /// `ConfirmDeleteAgent` and `ConfirmNonDefaultBranch` gated reverse on
    /// `is_reverse_tab` alone, so the horizontal reverse key fell through to
    /// the forward arm and walked FORWARD in their three-stop rings, and
    /// `ConfigReloadFailed` had no reverse at all. Every migrated modal uses
    /// `focus_move_is_reverse`, which honours both.
    #[test]
    fn the_reverse_key_walks_backwards_in_every_three_stop_confirmation() {
        let reverse = KeyEvent::new(KeyCode::Left, KeyModifiers::NONE);

        // ── ConfirmDeleteAgent: Cancel -> Delete -> Checkbox.
        let mut app = test_app(default_bindings());
        app.prompt = PromptState::ConfirmDeleteAgent {
            offer: crate::app::DeleteBranchOffer::Pending,
            attached: Vec::new(),
            delete_branch: Some(false),
            delete_other_branches: None,
            session_id: "s1".to_string(),
            agent_label: "b".to_string(),
            target: crate::app::DeleteAgentTarget::Managed {
                branch_name: "b".to_string(),
                worktree_shared: false,
            },
            focus: DeleteAgentFocus::Cancel,
            delete_worktree: false,
        };
        app.handle_key(reverse).expect("reverse");
        match &app.prompt {
            PromptState::ConfirmDeleteAgent { focus, .. } => assert_eq!(
                *focus,
                DeleteAgentFocus::WorktreeCheckbox,
                "reverse from the first stop must land on the LAST"
            ),
            other => panic!("expected the delete confirmation, got {other:?}"),
        }

        // ── ConfirmNonDefaultBranch: Cancel -> Add -> Checkbox.
        let mut app = test_app(default_bindings());
        app.prompt = PromptState::ConfirmNonDefaultBranch {
            add: crate::app::PendingProjectAdd {
                path: "/tmp/project".to_string(),
                name: "project".to_string(),
            },
            current_branch: "feature".to_string(),
            kind: BranchWarningKind::Known {
                default_branch: "main".to_string(),
            },
            focus: ConfirmNonDefaultBranchFocus::Cancel,
            checkout_default: true,
        };
        app.handle_key(reverse).expect("reverse");
        match &app.prompt {
            PromptState::ConfirmNonDefaultBranch { focus, .. } => assert_eq!(
                *focus,
                ConfirmNonDefaultBranchFocus::Checkbox,
                "reverse from the first stop must land on the LAST"
            ),
            other => panic!("expected the branch confirmation, got {other:?}"),
        }

        // ── ConfigReloadFailed: Close -> Apply -> Checkbox.
        let mut app = test_app(default_bindings());
        app.prompt = PromptState::ConfigReloadFailed {
            error: "boom".to_string(),
            recover_old_config: false,
            focus: ConfigReloadFailedFocus::Close,
            scroll: 0,
        };
        app.handle_key(reverse).expect("reverse");
        match &app.prompt {
            PromptState::ConfigReloadFailed { focus, .. } => assert_eq!(
                *focus,
                ConfigReloadFailedFocus::Checkbox,
                "reverse from the first stop must land on the LAST"
            ),
            other => panic!("expected the reload failure, got {other:?}"),
        }
    }

    #[test]
    fn confirm_discard_file_shows_engine_refusal_through_set_engine_error_and_keeps_prefix() {
        use crate::statusline::StatusTone;
        use dux_core::operations::{InTheWay, OperationKind};
        use dux_core::prose::{Prose, ProseSegment};

        let mut app = test_app(default_bindings());
        let worktree = app
            .selected_session()
            .expect("selected session")
            .directory()
            .to_string();
        // The refusal names the folder as the filesystem resolves it, which
        // differs from the spelling the test built when the temporary folder
        // sits behind a symbolic link (macOS).
        let short_wt = dux_core::home_path::shorten_home(
            &std::fs::canonicalize(&worktree).expect("worktree folder"),
        );

        // 1. Structured refusal from row_discard_file (worktree held by a removal claim)
        // shows the folder as a chip without adding "Discard failed: ".
        let claim = app
            .engine
            .worktree_ops()
            .claim_for_destructive(std::path::Path::new(&worktree))
            .expect("claim worktree");
        app.prompt = PromptState::ConfirmDiscardFile {
            file_path: "a.txt".to_string(),
            kind: dux_core::model::ChangedFileKind::File,
            plain_folder: false,
            fate: crate::app::DiscardFileFate::Restore,
            focus: ConfirmFocus::Cancel,
        };
        let calls_before = crate::app::ENGINE_REFUSAL_STATUS_CALLS.get();
        app.resolve_confirm_discard_file(ConfirmAnswer::Confirm);
        drop(claim);
        assert_eq!(
            crate::app::ENGINE_REFUSAL_STATUS_CALLS.get(),
            calls_before + 1,
            "confirming a refused discard must show the refusal through the shared helper"
        );
        assert_eq!(app.status.tone(), StatusTone::Error);
        assert!(
            !app.status.text().starts_with("Discard failed:"),
            "structured refusal must not be wrapped: {}",
            app.status.text()
        );
        let (_, _, status_text) = app
            .status
            .most_recent_tui_status()
            .expect("discard refusal status");
        let segments = status_text
            .segments()
            .expect("discard refusal must carry prose segments");
        assert!(
            segments.contains(&ProseSegment::Name {
                name: short_wt,
                quoted: false,
            }),
            "folder must be a chip segment: {segments:?}"
        );

        // 2. Shared helper handles InTheWay and git::Refusal without "Discard failed: ",
        // while keeping "Discard failed: " for plain errors.
        app.set_engine_error_or(
            &anyhow::Error::new(InTheWay {
                id: "op-cfg-9".to_string(),
                kind: OperationKind::ConfigWrite,
            }),
            |err| format!("Discard failed: {err}").into(),
        );
        assert!(
            !app.status.text().contains("op-cfg-9")
                && !app.status.text().starts_with("Discard failed:")
                && app
                    .status
                    .text()
                    .contains("still being written to config.toml"),
            "InTheWay must go through terminal_refusal: {}",
            app.status.text()
        );

        app.set_engine_error_or(
            &anyhow::Error::new(dux_core::git::Refusal::prose(
                Prose::new().text("Cannot discard ").name("a.txt").text("."),
            )),
            |err| format!("Discard failed: {err}").into(),
        );
        let (_, _, status_text) = app
            .status
            .most_recent_tui_status()
            .expect("git refusal status");
        assert!(
            status_text
                .segments()
                .is_some_and(|segs| segs.contains(&ProseSegment::Name {
                    name: "a.txt".into(),
                    quoted: false,
                })),
            "git::Refusal must keep its chips: {:?}",
            status_text.segments()
        );

        app.set_engine_error_or(&anyhow::anyhow!("boom"), |err| {
            format!("Discard failed: {err}").into()
        });
        assert_eq!(app.status.text(), "Discard failed: boom");
    }

    /// Confirming a create onto a branch that already exists names that branch
    /// and the project as chips.
    #[test]
    fn the_existing_branch_create_busy_draws_the_branch_and_project_as_chips() {
        let mut app = test_app(default_bindings());
        let request = CreateAgentRequest::NewProject {
            project: app.engine.projects[0].clone(),
            custom_name: None,
            use_existing_branch: false,
            pull_before_create: false,
            copy_uncommitted_changes: false,
            cloned: None,
        };
        app.prompt = PromptState::ConfirmUseExistingBranch {
            request,
            branch_name: "feature".to_string(),
            location: crate::git::BranchLocation::Local,
            focus: ConfirmFocus::Confirm,
        };
        app.resolve_confirm_use_existing_branch(ConfirmAnswer::Confirm);
        drain_worker_events_until(&mut app, "existing-branch create busy", |app| {
            app.status.text().contains("Attaching to existing branch")
        });
        let names = status_chip_names(&app, "existing-branch create busy");
        let busy = app.status.text();
        // The create makes its working copy under the app's scratch directory on a
        // worker thread, so the assertions wait for the create to end: one that
        // fails first would leave it running into the removed directory.
        drain_worker_events_until(&mut app, "the create to end", |app| {
            !app.engine
                .is_in_flight(&dux_core::engine::InFlightKey::CreateAgent)
        });
        assert!(
            names.contains(&"feature".to_string()),
            "the branch must be a chip: {busy}"
        );
        assert!(
            names.contains(&"demo".to_string()),
            "the project must be a chip: {busy}"
        );
    }

    // ══════════════════════════════════════════════════════════════════════
    // Every two-button confirmation reports its focus with the shared
    // `ConfirmFocus` type: a `bool` cannot say which control has focus, and
    // `false` at a call site reads as a checkbox that is off.
    // ══════════════════════════════════════════════════════════════════════

    /// The two-button confirmations, each named by the way the app opens it.
    /// Every entry drives a real construction site; none writes a `focus:`
    /// literal.
    const TWO_BUTTON_CONFIRMATIONS: [&str; 9] = [
        "ConfirmDeleteTerminal",
        "ConfirmCloseTab",
        "ConfirmQuit",
        "ConfirmDiscardFile",
        "ConfirmCreateInitialCommit",
        "ConfirmInitRepo",
        "ConfirmUseExistingBranch",
        "ConfirmKillRunning",
        "PendingMacroDelete",
    ];
    #[test]
    fn rename_checkbox_click_toggles_it_and_moves_focus_there() {
        let mut app = test_app(default_bindings());
        app.prompt = PromptState::RenameSession {
            session_id: "session-1".to_string(),
            input: TextInput::with_text("agent".to_string()),
            rename_branch: false,
            focus: RenameSessionFocus::Input,
            branch_named: true,
            open_pr: None,
            pushed: false,
        };
        install_rename_overlay(&mut app);

        app.handle_mouse(mouse(MouseEventKind::Down(MouseButton::Left), 26, 12));

        match &app.prompt {
            PromptState::RenameSession {
                rename_branch,
                focus,
                ..
            } => {
                assert!(*rename_branch, "a click should toggle the checkbox");
                assert_eq!(
                    *focus,
                    RenameSessionFocus::RenameBranchCheckbox,
                    "a click should move focus onto what it acted on"
                );
            }
            other => panic!("expected RenameSession, got {other:?}"),
        }

        // Clicking back into the field returns focus to it.
        app.handle_mouse(mouse(MouseEventKind::Down(MouseButton::Left), 26, 10));

        match &app.prompt {
            PromptState::RenameSession { focus, .. } => {
                assert_eq!(*focus, RenameSessionFocus::Input);
            }
            other => panic!("expected RenameSession, got {other:?}"),
        }
    }

    #[test]
    fn mouse_click_rename_checkbox_toggles_branch_rename() {
        let mut app = test_app(default_bindings());
        let sid = app.engine.sessions[0].id.clone();
        app.prompt = PromptState::RenameSession {
            session_id: sid,
            input: TextInput::with_text("rename me".to_string()),
            rename_branch: false,
            focus: RenameSessionFocus::Input,
            branch_named: true,
            open_pr: None,
            pushed: false,
        };
        install_rename_overlay(&mut app);

        app.handle_mouse(mouse(MouseEventKind::Down(MouseButton::Left), 30, 12));

        match &app.prompt {
            PromptState::RenameSession { rename_branch, .. } => assert!(*rename_branch),
            other => panic!("expected rename prompt, got {other:?}"),
        }
    }

    #[test]
    fn mouse_click_name_prompt_checkbox_toggles_randomized_name() {
        let mut app = test_app(default_bindings());
        let project = app.selected_project().cloned().expect("selected project");
        app.begin_new_agent_for_project(project);
        complete_create_agent_branch_inspection(&mut app, "main", "main");
        install_name_new_agent_overlay(&mut app);

        app.handle_mouse(mouse(MouseEventKind::Down(MouseButton::Left), 30, 12));

        match &app.prompt {
            PromptState::NameNewAgent {
                input,
                randomize_name,
                randomized_name,
                focus,
                ..
            } => {
                assert!(*randomize_name);
                assert_eq!(*focus, NameNewAgentFocus::RandomizedNameCheckbox);
                assert_ne!(input.text, "");
                assert_eq!(randomized_name.as_deref(), Some(input.text.as_str()));
            }
            other => panic!("expected name-new-agent prompt, got {other:?}"),
        }
    }

    fn install_name_new_agent_overlay(app: &mut App) {
        app.overlay_layout.active = OverlayMouseLayout::NameNewAgent {
            input: Rect::new(24, 10, 30, 1),
            checkbox: Some(OverlayCheckbox {
                id: OverlayCheckboxId::NameNewAgentRandomizedPetName,
                rect: Rect::new(24, 12, 34, 2),
            }),
            copy_checkbox: None,
            review_copy_checkbox: None,
        };
    }
}
