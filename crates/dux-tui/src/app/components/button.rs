//! Reusable rounded-border button widget for modal dialogs: a centered bold label
//! inside a `Block` with rounded borders, its colors swapped by focus and intent;
//! [`button_width_for`] and [`shared_button_width`] size a row.

use ratatui::Frame;
use ratatui::layout::{Alignment, Rect};
use ratatui::prelude::{Modifier, Style};
use ratatui::symbols::border;
use ratatui::text::{Line, Span};
use ratatui::widgets::{Block, Borders, Paragraph, Widget};

use super::centered::centered_x;
use super::ellipsis::ellipsize_end;
use super::wrap_lines::display_width;
use crate::theme::Theme;

/// Standard minimum button width used across modal dialogs. Longer labels grow
/// past it via [`button_width_for`] / [`shared_button_width`].
pub(crate) const MIN_BUTTON_WIDTH: u16 = 16;

/// Width that fits `label` between two rounded borders with one column of
/// padding on each side, never below [`MIN_BUTTON_WIDTH`], and one column wider
/// than that when the label could not sit with equal padding left and right;
/// measured in display columns.
pub(crate) fn button_width_for(label: &str) -> u16 {
    button_width_in(
        MIN_BUTTON_WIDTH.max(label_columns(label).saturating_add(4)),
        label,
    )
}

/// Largest width any of `labels` needs, so buttons sharing a row start from one
/// width and a changed label moves the row by one column at most;
/// [`MIN_BUTTON_WIDTH`] for an empty slice. Draw each button at
/// [`button_width_in`] this width.
pub(crate) fn shared_button_width(labels: &[&str]) -> u16 {
    labels
        .iter()
        .map(|label| MIN_BUTTON_WIDTH.max(label_columns(label).saturating_add(4)))
        .max()
        .unwrap_or(MIN_BUTTON_WIDTH)
}

/// The width of the button for `label` in a row whose shared width is `shared`:
/// `shared`, or one column more when the columns left around the label would
/// split unevenly.
pub(crate) fn button_width_in(shared: u16, label: &str) -> u16 {
    let spare = shared
        .saturating_sub(2)
        .saturating_sub(label_columns(label));
    shared.saturating_add(spare % 2)
}

fn label_columns(label: &str) -> u16 {
    u16::try_from(display_width(label)).unwrap_or(u16::MAX)
}

/// Every modal button is three rows: the rounded ring and the label between.
pub(crate) const BUTTON_HEIGHT: u16 = 3;

/// The one gap between two buttons that share a row: two columns, so an
/// imprecise click lands on the gap rather than on the other button.
pub(crate) const BUTTON_GAP: u16 = 2;

/// Lays out `N` buttons of the given `widths` [`BUTTON_GAP`] apart, centred as a
/// group in `area` with any odd slack on the right, [`BUTTON_HEIGHT`] rows tall;
/// a row wider than `area` starts at its left edge and runs past it, so the
/// caller clips.
pub(crate) fn button_row<const N: usize>(area: Rect, widths: [u16; N]) -> [Rect; N] {
    let count = u16::try_from(N).unwrap_or(u16::MAX);
    let total = widths
        .iter()
        .fold(0u16, |sum, width| sum.saturating_add(*width))
        .saturating_add(BUTTON_GAP.saturating_mul(count.saturating_sub(1)));
    let mut x = centered_x(area, total);
    widths.map(|width| {
        let rect = Rect {
            x,
            y: area.y,
            width,
            height: BUTTON_HEIGHT,
        };
        x = x.saturating_add(width).saturating_add(BUTTON_GAP);
        rect
    })
}

/// Visual focus state of a button, mapped at render time to a border and label
/// color pair; `Disabled` overrides any focus state, and `DisabledFocused` keeps
/// the focus ring of its kind with a dimmed label, so a dialog still shows which
/// control has focus while that control cannot be pressed.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum ButtonState {
    Normal,
    Focused,
    Disabled,
    DisabledFocused,
}

impl ButtonState {
    /// Whether the button cannot be pressed.
    pub(crate) fn unavailable(self) -> bool {
        matches!(self, ButtonState::Disabled | ButtonState::DisabledFocused)
    }
}

/// Identifier for every modal button that can be activated by mouse; `app::prompt_router`
/// converts the broader hit-test target `PromptMouseTarget` to these and returns
/// `None` for the rest.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum ButtonPressedTarget {
    RuntimeKillCancel,
    RuntimeKillHovered,
    RuntimeKillSelected,
    RuntimeKillVisible,
    ConfirmKillCancel,
    StopProgramsKeep,
    StopProgramsStop,
    ConfirmKillConfirm,
    ConfirmDeleteCancel,
    ConfirmDeleteConfirm,
    /// The worktree manager's removal confirmation (distinct from the agent
    /// delete above: it removes a worktree nobody holds).
    ConfirmDeleteWorktreeCancel,
    ConfirmDeleteWorktreeConfirm,
    /// The manager's delete of a folder a worktree removal left behind.
    ConfirmDeleteLeftoverFolderCancel,
    ConfirmDeleteLeftoverFolderConfirm,
    ConfirmDeleteTerminalCancel,
    ConfirmDeleteTerminalConfirm,
    ConfirmCloseTabCancel,
    ConfirmCloseTabConfirm,
    ConfirmStopTabCancel,
    ConfirmStopTabConfirm,
    ConfirmDetachAgentCancel,
    ConfirmDetachAgentConfirm,
    ConfirmRecreateWorkingCopyCancel,
    ConfirmRecreateWorkingCopyConfirm,
    ConfirmCheckoutDefaultBranchCancel,
    ConfirmCheckoutDefaultBranchConfirm,
    ConfirmChangeBaseBranchCancel,
    ConfirmChangeBaseBranchConfirm,
    ProjectInfoClose,
    ConfirmDeleteProjectCancel,
    ConfirmDeleteProjectConfirm,
    ConfirmRemoveProjectCancel,
    ConfirmRemoveProjectConfirm,
    ConfirmDeleteMacroCancel,
    ConfirmDeleteMacroConfirm,
    /// The macro editor's own buttons (distinct from the nested delete-confirm
    /// above): Cancel abandons the edit, Save writes the macro to config.
    EditMacroCancel,
    EditMacroSave,
    /// The `Configure*` modals' shared pair: Cancel abandons the edit, Save writes
    /// the startup command / environment block.
    ConfigureFieldCancel,
    ConfigureFieldSave,
    ConfirmQuitCancel,
    ConfirmQuitConfirm,
    ConfirmDiscardCancel,
    ConfirmDiscardConfirm,
    ConfirmCreateInitialCommitCancel,
    ConfirmCreateInitialCommitConfirm,
    ConfirmInitRepoCancel,
    ConfirmInitRepoConfirm,
    ConfirmNonDefaultBranchCancel,
    ConfirmNonDefaultBranchAdd,
    ConfirmUseExistingBranchCancel,
    ConfirmUseExistingBranchUse,
    ConfigReloadFailedClose,
    ConfigReloadFailedApply,
    AddProjectFailedOk,
    /// The Create-Agent-From-PR modal's secondary action, offered only when no
    /// project has been chosen: it hands over to the project selector and returns.
    PullRequestChooseProject,
    CloneChooseExisting,
    /// The standalone name modal's way on to the existing-folder browser.
    StandaloneUseExistingFolder,
    AgentInfoClose,
    StartupCommandLogsClose,
    /// The first-load modal's pill buttons. Not drawn by [`Button`] (they are
    /// one-row accent-filled pills), but they ride the same press machinery.
    FirstLoadPrimary,
    FirstLoadSecondary,
    /// The welcome screen's footer address, which opens the site and stays.
    FirstLoadLink,
    /// The take-over card's single button; the card is not a modal, so its press
    /// is tracked in its own field rather than in `App::pressed_button`.
    TakeOverCard,
    /// The dormant-tab card's Start button. Not a modal either, for the same
    /// reason as the take-over card above, and tracked in its own field.
    DormantTabCard,
    /// The stopped tab's card's Start a new conversation, tracked like its Start.
    DormantCardNewConversation,
    /// The stopped tab's card's Go to that tab, tracked like its Start.
    DormantCardGoToTab,
}

/// In-flight state for a button the user is pressing: `target` took the
/// mouse-down and `inside` says whether the cursor is still over it, since the
/// release fires only when it is, so dragging off cancels the click.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct PressedButton {
    pub(crate) target: ButtonPressedTarget,
    pub(crate) inside: bool,
}

/// The state a button renders in from the one it rests in and the app-wide press
/// state: a matching press with the cursor inside shows the focused look without
/// moving keyboard focus, and a disabled button stays disabled.
pub(crate) fn button_state_for(
    target: ButtonPressedTarget,
    pressed: Option<PressedButton>,
    resting: ButtonState,
) -> ButtonState {
    if resting.unavailable() {
        return resting;
    }
    if matches!(pressed, Some(p) if p.target == target && p.inside) {
        return ButtonState::Focused;
    }
    resting
}

/// Semantic intent of a button, driving the theme color of the focused border:
/// red for destructive, cyan for safe.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum ButtonKind {
    /// Safe action: dismissals, applies, navigations. Cyan when focused.
    Confirm,
    /// Destructive action: deletes, quits, anything that loses data or skips a
    /// safety check. Red when focused.
    Danger,
}

#[cfg(test)]
thread_local! {
    /// Every area a button was drawn into on this thread, for tests that check
    /// the room around the buttons of a dialog.
    pub(crate) static DRAWN: std::cell::RefCell<Vec<Rect>> = const { std::cell::RefCell::new(Vec::new()) };
}

/// Note that a button was drawn into `area`, for a button that is not drawn by
/// [`Button`].
#[cfg(test)]
pub(crate) fn record_drawn(area: Rect) {
    DRAWN.with_borrow_mut(|drawn| drawn.push(area));
}

/// Builder-style button widget: owns a label and its focus/intent state and
/// renders itself given a theme; [`button_width_for`] sizes it alone, and
/// [`button_width_in`] within a row's [`shared_button_width`].
#[derive(Clone, Debug)]
pub(crate) struct Button<'a> {
    label: &'a str,
    state: ButtonState,
    kind: ButtonKind,
}

impl<'a> Button<'a> {
    pub(crate) fn new(label: &'a str) -> Self {
        Self {
            label,
            state: ButtonState::Normal,
            kind: ButtonKind::Confirm,
        }
    }

    pub(crate) fn state(mut self, state: ButtonState) -> Self {
        self.state = state;
        self
    }

    pub(crate) fn kind(mut self, kind: ButtonKind) -> Self {
        self.kind = kind;
        self
    }

    /// Renders into `area`: a rounded-border block 3 rows tall with the label
    /// centered on the middle row; the caller sizes `area`, and the widget does
    /// not clip or wrap.
    pub(crate) fn render(self, frame: &mut Frame<'_>, area: Rect, theme: &Theme) {
        #[cfg(test)]
        record_drawn(area);
        let (border_color, fg) = match self.state {
            ButtonState::Focused => match self.kind {
                ButtonKind::Confirm => (theme.button_confirm_border, theme.button_active_fg),
                ButtonKind::Danger => (theme.button_danger_border, theme.button_active_fg),
            },
            ButtonState::DisabledFocused => match self.kind {
                ButtonKind::Confirm => (theme.button_confirm_border, theme.hint_dim_desc_fg),
                ButtonKind::Danger => (theme.button_danger_border, theme.hint_dim_desc_fg),
            },
            ButtonState::Normal => (theme.border_normal, theme.hint_desc_fg),
            ButtonState::Disabled => (theme.border_normal, theme.hint_dim_desc_fg),
        };
        // Disabled buttons drop BOLD so they fade; the rest stay bold to keep the row legible.
        let mut label_style = Style::default().fg(fg);
        if !self.state.unavailable() {
            label_style = label_style.add_modifier(Modifier::BOLD);
        }
        let block = Block::default()
            .borders(Borders::ALL)
            .border_set(border::ROUNDED)
            .border_style(Style::default().fg(border_color));
        let inner = block.inner(area);
        block.render(area, frame.buffer_mut());
        // Centred through the shared helper rather than `Alignment::Center`, which
        // halves each width on its own; the sizing helpers leave no odd column, and
        // a label too wide for the button is cut with the shared ellipsis.
        let label = ellipsize_end(self.label, usize::from(inner.width));
        let label_w = u16::try_from(display_width(&label)).unwrap_or(u16::MAX);
        let label_area = Rect {
            x: centered_x(inner, label_w),
            width: label_w.min(inner.width),
            ..inner
        };
        Paragraph::new(Line::from(Span::styled(label, label_style)))
            .alignment(Alignment::Left)
            .render(label_area, frame.buffer_mut());
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The label sits with the same padding left and right, in a button sized
    /// alone and in one stretched to its row's shared width.
    ///
    /// Ratatui's `Alignment::Center` halves each width on its own, so an odd
    /// label in an even button came out one cell right of centre, and a label
    /// whose spare columns are odd cannot be centred at all: the button grows by
    /// one column instead. Measured off a rendered frame, because the arithmetic
    /// is what went wrong.
    #[test]
    fn a_buttons_label_has_equal_padding_on_both_sides() {
        use ratatui::Terminal;
        use ratatui::backend::TestBackend;

        // "Take over" is 9 columns and cannot be centred in 16: it takes 17.
        // "Cancel" is 6 and can. Both are also drawn in a row sharing a 19 width.
        for (label, width) in [
            ("Take over", 17),
            ("Cancel", 16),
            ("Check Out & Add", button_width_in(19, "Check Out & Add")),
            ("Cancel", button_width_in(19, "Cancel")),
        ] {
            let mut terminal = Terminal::new(TestBackend::new(width, 3)).expect("terminal");
            terminal
                .draw(|frame| {
                    Button::new(label).render(frame, frame.area(), &Theme::default_dark());
                })
                .expect("render frame");
            let buffer = terminal.backend().buffer();
            let inside: Vec<String> = (1..width - 1)
                .map(|x| buffer[(x, 1u16)].symbol().to_string())
                .collect();
            let left = inside.iter().take_while(|c| *c == " ").count();
            let right = inside.iter().rev().take_while(|c| *c == " ").count();
            assert_eq!(
                left, right,
                "\"{label}\" in a {width}-wide button rendered as {inside:?}"
            );
        }
    }

    /// A button grows by the one column its label needs to be centred, alone or
    /// in a row; a label that already centres keeps the width.
    #[test]
    fn a_button_grows_one_column_only_when_its_label_cannot_be_centred() {
        assert_eq!(button_width_for("Take over"), 17);
        assert_eq!(button_width_for("Cancel"), 16);
        assert_eq!(button_width_for("Close"), 17);
        assert_eq!(button_width_in(19, "Check Out & Add"), 19);
        assert_eq!(button_width_in(19, "Cancel"), 20);
    }

    #[test]
    fn button_width_for_short_label_clamps_to_min() {
        assert_eq!(button_width_for("Cancel"), MIN_BUTTON_WIDTH);
        assert_eq!(button_width_for("Delete"), MIN_BUTTON_WIDTH);
        assert_eq!(button_width_for("Add Anyway"), MIN_BUTTON_WIDTH);
        assert_eq!(shared_button_width(&["Close"]), MIN_BUTTON_WIDTH);
    }

    #[test]
    fn button_width_for_long_label_grows_past_min() {
        // 15 chars + 4 (2 padding + 2 borders) = 19.
        assert_eq!(button_width_for("Check Out & Add"), 19);
    }

    /// A label is measured in the columns it is drawn in: nine wide glyphs are
    /// eighteen columns, so the button is twenty-two wide, not thirteen chars'
    /// worth clamped up to the minimum.
    #[test]
    fn button_width_for_counts_display_columns() {
        assert_eq!(button_width_for("ワークツリーを削除"), 22);
    }

    /// A button squeezed narrower than its label (a clipped row on a narrow
    /// screen) cuts the label with the shared ellipsis inside its ring.
    #[test]
    fn a_squeezed_button_marks_its_cut_label() {
        use ratatui::Terminal;
        use ratatui::backend::TestBackend;

        let mut terminal = Terminal::new(TestBackend::new(10, 3)).expect("terminal");
        terminal
            .draw(|frame| {
                Button::new("Delete worktree").render(frame, frame.area(), &Theme::default_dark());
            })
            .expect("render frame");
        let buffer = terminal.backend().buffer();
        let row: String = (0..10).map(|x| buffer[(x, 1u16)].symbol()).collect();
        assert_eq!(row, "│Delete …│");
    }

    #[test]
    fn shared_button_width_picks_largest() {
        let labels = ["Cancel", "Add Anyway", "Check Out & Add"];
        assert_eq!(shared_button_width(&labels), 19);
    }

    /// Two buttons a column apart in width, the one gap between them, centred as
    /// a pair with the odd column of slack on the right, as every centred thing
    /// in the app is.
    #[test]
    fn a_button_row_is_centred_with_one_gap() {
        let [left, right] = button_row::<2>(Rect::new(10, 5, 40, 3), [16, 17]);
        assert_eq!(left, Rect::new(12, 5, 16, BUTTON_HEIGHT));
        assert_eq!(right, Rect::new(12 + 16 + BUTTON_GAP, 5, 17, BUTTON_HEIGHT));
        let slack_left = left.x - 10;
        let slack_right = 50 - right.right();
        assert_eq!((slack_left, slack_right), (2, 3));
    }

    #[test]
    fn shared_button_width_falls_back_when_empty() {
        assert_eq!(shared_button_width(&[]), MIN_BUTTON_WIDTH);
    }

    #[test]
    fn button_state_for_pressed_inside_returns_focused() {
        assert_eq!(
            button_state_for(
                ButtonPressedTarget::ConfirmKillConfirm,
                Some(PressedButton {
                    target: ButtonPressedTarget::ConfirmKillConfirm,
                    inside: true
                }),
                ButtonState::Normal
            ),
            ButtonState::Focused
        );
    }

    #[test]
    fn button_state_for_pressed_outside_falls_back_to_focused_signal() {
        assert_eq!(
            button_state_for(
                ButtonPressedTarget::ConfirmKillConfirm,
                Some(PressedButton {
                    target: ButtonPressedTarget::ConfirmKillConfirm,
                    inside: false
                }),
                ButtonState::Normal
            ),
            ButtonState::Normal
        );
        assert_eq!(
            button_state_for(
                ButtonPressedTarget::ConfirmKillConfirm,
                Some(PressedButton {
                    target: ButtonPressedTarget::ConfirmKillConfirm,
                    inside: false
                }),
                ButtonState::Focused
            ),
            ButtonState::Focused
        );
    }

    #[test]
    fn button_state_for_pressed_on_other_button_does_not_leak() {
        // A press on the Kill button must not visually affect Cancel.
        assert_eq!(
            button_state_for(
                ButtonPressedTarget::ConfirmKillCancel,
                Some(PressedButton {
                    target: ButtonPressedTarget::ConfirmKillConfirm,
                    inside: true
                }),
                ButtonState::Normal
            ),
            ButtonState::Normal
        );
    }

    #[test]
    fn button_state_for_disabled_overrides_a_press() {
        // A button that becomes unactivatable mid-drag must not pretend it
        // is armed.
        assert_eq!(
            button_state_for(
                ButtonPressedTarget::RuntimeKillSelected,
                Some(PressedButton {
                    target: ButtonPressedTarget::RuntimeKillSelected,
                    inside: true
                }),
                ButtonState::Disabled
            ),
            ButtonState::Disabled
        );
    }

    #[test]
    fn button_state_for_no_press_uses_focus_signal() {
        assert_eq!(
            button_state_for(
                ButtonPressedTarget::ConfirmQuitConfirm,
                None,
                ButtonState::Focused
            ),
            ButtonState::Focused
        );
        assert_eq!(
            button_state_for(
                ButtonPressedTarget::ConfirmQuitConfirm,
                None,
                ButtonState::Normal
            ),
            ButtonState::Normal
        );
    }
}
