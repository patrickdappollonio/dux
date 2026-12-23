//! Pure hit-testing: which surface, row or cell a screen point names, the
//! overlay row mapping and the click-to-caret maths.

use super::components::wrap_lines::cluster_width;
use super::modal::click_target;
use super::startup_log::STARTUP_LOG_ROW_HEIGHT;
use super::{
    App, DraggedDivider, FullscreenOverlay, MouseTarget, OverlayCheckbox, OverlayMouseLayout,
    PromptMouseTarget, RightSection,
};
use ratatui::layout::Rect;

pub(super) fn contains_point(rect: Rect, column: u16, row: u16) -> bool {
    rect.width > 0
        && rect.height > 0
        && column >= rect.x
        && column < rect.x.saturating_add(rect.width)
        && row >= rect.y
        && row < rect.y.saturating_add(rect.height)
}

pub(super) fn relative_point(rect: Rect, column: u16, row: u16) -> Option<(u16, u16)> {
    contains_point(rect, column, row)
        .then_some((column.saturating_sub(rect.x), row.saturating_sub(rect.y)))
}

pub(super) fn relative_point_clamped(rect: Rect, column: u16, row: u16) -> (u16, u16) {
    let column = column
        .max(rect.x)
        .min(rect.x.saturating_add(rect.width.saturating_sub(1)));
    let row = row
        .max(rect.y)
        .min(rect.y.saturating_add(rect.height.saturating_sub(1)));
    (column.saturating_sub(rect.x), row.saturating_sub(rect.y))
}

/// [`cursor_from_single_line_position`] for a field drawn scrolled to its caret:
/// the click is mapped through the same offset the field was drawn at.
pub(super) fn cursor_from_single_line_click(
    text: &str,
    cursor: usize,
    text_area: Rect,
    prefix_width: usize,
    column: u16,
) -> usize {
    let skip = super::render::single_line_scroll(text, cursor, prefix_width, text_area.width);
    skip + cursor_from_single_line_position(&text[skip..], text_area, prefix_width, column)
}

/// Map a clicked column to a byte caret offset in a single-line field, walking
/// display columns and grapheme clusters. A click on a wide glyph's second cell
/// resolves before the glyph, whose caret paints the whole cell; past the end yields `text.len()`.
fn cursor_from_single_line_position(
    text: &str,
    text_area: Rect,
    prefix_width: usize,
    column: u16,
) -> usize {
    use unicode_segmentation::UnicodeSegmentation;

    let relative_col = usize::from(column.saturating_sub(text_area.x));
    let mut target_col = relative_col.saturating_sub(prefix_width);
    for (idx, glyph) in text.grapheme_indices(true) {
        let width = cluster_width(glyph).max(1);
        if target_col < width {
            return idx;
        }
        target_col -= width;
    }
    text.len()
}

/// A filterable list overlay's published geometry: its search field, when it
/// has one, its list, how many rows the list holds and how far it is scrolled.
#[derive(Clone, Copy)]
struct SearchableOverlay {
    input: Option<Rect>,
    list: Rect,
    items: usize,
    offset: usize,
}

impl App {
    pub(super) fn overlay_row_at(
        rect: Rect,
        offset: usize,
        items: usize,
        column: u16,
        row: u16,
    ) -> Option<usize> {
        Self::overlay_row_at_sized(rect, offset, items, 1, column, row)
    }

    /// Map a screen row into a list whose offset counts multi-row items.
    fn overlay_row_at_sized(
        rect: Rect,
        offset: usize,
        items: usize,
        rows_per_item: u16,
        column: u16,
        row: u16,
    ) -> Option<usize> {
        // The picker list's own hit test, so the rows a click resolves against
        // are exactly the rows the list drew.
        super::components::PickerListLayout {
            list: rect,
            items,
            offset,
        }
        .item_at(rows_per_item, column, row)
    }

    fn searchable_overlay_target(
        overlay: SearchableOverlay,
        input_target: PromptMouseTarget,
        item_target: fn(usize) -> PromptMouseTarget,
        column: u16,
        row: u16,
    ) -> Option<PromptMouseTarget> {
        if overlay
            .input
            .is_some_and(|rect| contains_point(rect, column, row))
        {
            Some(input_target)
        } else {
            Self::overlay_row_at(overlay.list, overlay.offset, overlay.items, column, row)
                .map(item_target)
        }
    }

    fn checkbox_before_buttons_target(
        checkbox: Option<OverlayCheckbox>,
        buttons: &[(Rect, PromptMouseTarget)],
        column: u16,
        row: u16,
    ) -> Option<PromptMouseTarget> {
        if let Some(checkbox) = checkbox
            && contains_point(checkbox.rect, column, row)
        {
            return Some(PromptMouseTarget::Checkbox(checkbox.id));
        }
        click_target(buttons, column, row)
    }

    fn startup_command_logs_target(
        input: Option<Rect>,
        list: Rect,
        items: usize,
        offset: usize,
        close_button: Rect,
        column: u16,
        row: u16,
    ) -> Option<PromptMouseTarget> {
        if input.is_some_and(|rect| contains_point(rect, column, row)) {
            return Some(PromptMouseTarget::StartupCommandLogsInput);
        }
        if contains_point(close_button, column, row) {
            return Some(PromptMouseTarget::StartupCommandLogsClose);
        }
        Self::overlay_row_at_sized(list, offset, items, STARTUP_LOG_ROW_HEIGHT, column, row)
            .map(PromptMouseTarget::StartupCommandLogItem)
    }

    fn macro_editor_target(
        name_input: Rect,
        text_input: Rect,
        surface_options: [Rect; 3],
        cancel_button: Rect,
        save_button: Rect,
        column: u16,
        row: u16,
    ) -> Option<PromptMouseTarget> {
        click_target(
            &[
                (name_input, PromptMouseTarget::MacroNameInput),
                (text_input, PromptMouseTarget::MacroTextInput),
                (cancel_button, PromptMouseTarget::MacroCancel),
                (save_button, PromptMouseTarget::MacroSave),
            ],
            column,
            row,
        )
        .or_else(|| {
            surface_options
                .iter()
                .position(|rect| contains_point(*rect, column, row))
                .map(PromptMouseTarget::MacroSurfaceOption)
        })
    }

    fn kill_running_target(
        overlay: SearchableOverlay,
        cancel_button: Rect,
        hovered_button: Rect,
        selected_button: Rect,
        visible_button: Rect,
        column: u16,
        row: u16,
    ) -> Option<PromptMouseTarget> {
        if let Some(target) = Self::searchable_overlay_target(
            overlay,
            PromptMouseTarget::RuntimeKillInput,
            PromptMouseTarget::RuntimeKillItem,
            column,
            row,
        ) {
            return Some(target);
        }
        click_target(
            &[
                (cancel_button, PromptMouseTarget::RuntimeKillCancel),
                (hovered_button, PromptMouseTarget::RuntimeKillHovered),
                (selected_button, PromptMouseTarget::RuntimeKillSelected),
                (visible_button, PromptMouseTarget::RuntimeKillVisible),
            ],
            column,
            row,
        )
    }

    fn name_new_agent_target(
        input: Rect,
        checkboxes: [Option<OverlayCheckbox>; 3],
        column: u16,
        row: u16,
    ) -> Option<PromptMouseTarget> {
        for checkbox in checkboxes.into_iter().flatten() {
            if contains_point(checkbox.rect, column, row) {
                return Some(PromptMouseTarget::Checkbox(checkbox.id));
            }
        }
        contains_point(input, column, row).then_some(PromptMouseTarget::NameNewAgentInput)
    }

    fn pull_request_input_target(
        input: Rect,
        choose_project: Option<Rect>,
        column: u16,
        row: u16,
    ) -> Option<PromptMouseTarget> {
        if choose_project.is_some_and(|button| contains_point(button, column, row)) {
            Some(PromptMouseTarget::PullRequestChooseProject)
        } else {
            contains_point(input, column, row).then_some(PromptMouseTarget::PullRequestInput)
        }
    }

    #[expect(
        clippy::too_many_lines,
        reason = "one short arm per published overlay layout, each handing its rects to that layout's hit test"
    )]
    pub(super) fn prompt_mouse_target(&self, column: u16, row: u16) -> Option<PromptMouseTarget> {
        match self.overlay_layout.active {
            OverlayMouseLayout::Command {
                input,
                list,
                items,
                offset,
                ..
            } => Self::searchable_overlay_target(
                SearchableOverlay {
                    input: Some(input),
                    list,
                    items,
                    offset,
                },
                PromptMouseTarget::CommandInput,
                PromptMouseTarget::CommandItem,
                column,
                row,
            ),
            OverlayMouseLayout::BrowseProjects {
                input,
                list,
                items,
                offset,
                chooser,
            } => chooser
                .and_then(|chooser| {
                    Self::searchable_overlay_target(
                        SearchableOverlay {
                            input: chooser.input,
                            list: chooser.list,
                            items: chooser.items,
                            offset: chooser.offset,
                        },
                        PromptMouseTarget::StandaloneChooserInput,
                        PromptMouseTarget::StandaloneChooserItem,
                        column,
                        row,
                    )
                })
                .or_else(|| {
                    Self::searchable_overlay_target(
                        SearchableOverlay {
                            input,
                            list,
                            items,
                            offset,
                        },
                        PromptMouseTarget::BrowseProjectInput,
                        PromptMouseTarget::BrowseProjectItem,
                        column,
                        row,
                    )
                }),
            OverlayMouseLayout::PickEditor {
                list,
                items,
                offset,
                ..
            } => Self::overlay_row_at(list, offset, items, column, row)
                .map(PromptMouseTarget::PickEditorItem),
            OverlayMouseLayout::PickProjectWorktree {
                list,
                items,
                offset,
                ..
            } => Self::overlay_row_at(list, offset, items, column, row)
                .map(PromptMouseTarget::PickProjectWorktreeItem),
            OverlayMouseLayout::ManageWorktrees {
                list,
                items,
                offset,
                ..
            } => Self::overlay_row_at(list, offset, items, column, row)
                .map(PromptMouseTarget::ManageWorktreeItem),
            OverlayMouseLayout::ConfirmDeleteWorktree {
                cancel_button,
                delete_button,
                checkbox,
            } => Self::checkbox_before_buttons_target(
                checkbox,
                &[
                    (
                        cancel_button,
                        PromptMouseTarget::ConfirmDeleteWorktreeCancel,
                    ),
                    (
                        delete_button,
                        PromptMouseTarget::ConfirmDeleteWorktreeConfirm,
                    ),
                ],
                column,
                row,
            ),
            OverlayMouseLayout::LeftoverFolderActions {
                list,
                items,
                offset,
            } => Self::overlay_row_at(list, offset, items, column, row)
                .map(PromptMouseTarget::LeftoverFolderActionItem),
            OverlayMouseLayout::OwnWorktreeActions {
                list,
                items,
                offset,
            } => Self::overlay_row_at(list, offset, items, column, row)
                .map(PromptMouseTarget::OwnWorktreeActionItem),
            OverlayMouseLayout::ConfirmDeleteLeftoverFolder {
                cancel_button,
                delete_button,
                checkbox,
            } => Self::checkbox_before_buttons_target(
                checkbox,
                &[
                    (
                        cancel_button,
                        PromptMouseTarget::ConfirmDeleteLeftoverFolderCancel,
                    ),
                    (
                        delete_button,
                        PromptMouseTarget::ConfirmDeleteLeftoverFolderConfirm,
                    ),
                ],
                column,
                row,
            ),
            OverlayMouseLayout::PickProject {
                input,
                list,
                items,
                offset,
            } => Self::searchable_overlay_target(
                SearchableOverlay {
                    input,
                    list,
                    items,
                    offset,
                },
                PromptMouseTarget::PickProjectInput,
                PromptMouseTarget::PickProjectItem,
                column,
                row,
            ),
            OverlayMouseLayout::None
            | OverlayMouseLayout::Help
            | OverlayMouseLayout::ResourceMonitor { .. }
            | OverlayMouseLayout::DebugInput { .. } => None,
            OverlayMouseLayout::StartupCommandLogs {
                input,
                list,
                items,
                offset,
                close_button,
                ..
            } => Self::startup_command_logs_target(
                input,
                list,
                items,
                offset,
                close_button,
                column,
                row,
            ),
            OverlayMouseLayout::ConfigureStartupCommand {
                input,
                cancel_button,
                save_button,
            } => click_target(
                &[
                    (input, PromptMouseTarget::StartupCommandInput),
                    (cancel_button, PromptMouseTarget::ConfigureFieldCancel),
                    (save_button, PromptMouseTarget::ConfigureFieldSave),
                ],
                column,
                row,
            ),
            OverlayMouseLayout::EditMacroList {
                list,
                items,
                offset,
            } => Self::overlay_row_at(list, offset, items, column, row)
                .map(PromptMouseTarget::MacroListItem),
            OverlayMouseLayout::EditMacros {
                name_input,
                text_input,
                surface_options,
                cancel_button,
                save_button,
            } => Self::macro_editor_target(
                name_input,
                text_input,
                surface_options,
                cancel_button,
                save_button,
                column,
                row,
            ),
            OverlayMouseLayout::ChangeTheme {
                list,
                items,
                offset,
                ..
            } => Self::overlay_row_at(list, offset, items, column, row)
                .map(PromptMouseTarget::ChangeThemeItem),
            OverlayMouseLayout::ChangeAgentProvider {
                list,
                items,
                offset,
            } => Self::overlay_row_at(list, offset, items, column, row)
                .map(PromptMouseTarget::ChangeAgentProviderItem),
            OverlayMouseLayout::ChangeDefaultProvider {
                list,
                items,
                offset,
            } => Self::overlay_row_at(list, offset, items, column, row)
                .map(PromptMouseTarget::ChangeDefaultProviderItem),
            OverlayMouseLayout::ChangeProjectDefaultProvider {
                list,
                items,
                offset,
            } => Self::overlay_row_at(list, offset, items, column, row)
                .map(PromptMouseTarget::ChangeProjectDefaultProviderItem),
            OverlayMouseLayout::SetTailscaleMode {
                list,
                items,
                offset,
            } => Self::overlay_row_at(list, offset, items, column, row)
                .map(PromptMouseTarget::SetTailscaleModeItem),
            OverlayMouseLayout::PullRequests {
                list,
                items,
                offset,
            } => Self::overlay_row_at(list, offset, items, column, row)
                .map(PromptMouseTarget::PullRequestItem),
            OverlayMouseLayout::KillRunning {
                input,
                list,
                items,
                offset,
                cancel_button,
                hovered_button,
                selected_button,
                visible_button,
            } => Self::kill_running_target(
                SearchableOverlay {
                    input,
                    list,
                    items,
                    offset,
                },
                cancel_button,
                hovered_button,
                selected_button,
                visible_button,
                column,
                row,
            ),
            OverlayMouseLayout::ConfirmKillRunning {
                cancel_button,
                kill_button,
            } => click_target(
                &[
                    (cancel_button, PromptMouseTarget::ConfirmKillCancel),
                    (kill_button, PromptMouseTarget::ConfirmKillConfirm),
                ],
                column,
                row,
            ),
            OverlayMouseLayout::StopPrograms {
                keep_button,
                stop_button,
            } => click_target(
                &[
                    (keep_button, PromptMouseTarget::StopProgramsKeep),
                    (stop_button, PromptMouseTarget::StopProgramsStop),
                ],
                column,
                row,
            ),
            OverlayMouseLayout::ConfirmDeleteAgent {
                cancel_button,
                delete_button,
                checkbox,
                branch_checkbox,
                other_branches_checkbox,
            } => {
                for branch_box in [branch_checkbox, other_branches_checkbox]
                    .into_iter()
                    .flatten()
                {
                    if contains_point(branch_box.rect, column, row) {
                        return Some(PromptMouseTarget::Checkbox(branch_box.id));
                    }
                }
                Self::checkbox_before_buttons_target(
                    checkbox,
                    &[
                        (cancel_button, PromptMouseTarget::ConfirmDeleteCancel),
                        (delete_button, PromptMouseTarget::ConfirmDeleteConfirm),
                    ],
                    column,
                    row,
                )
            }
            OverlayMouseLayout::ConfirmDeleteTerminal {
                cancel_button,
                delete_button,
            } => click_target(
                &[
                    (
                        cancel_button,
                        PromptMouseTarget::ConfirmDeleteTerminalCancel,
                    ),
                    (
                        delete_button,
                        PromptMouseTarget::ConfirmDeleteTerminalConfirm,
                    ),
                ],
                column,
                row,
            ),
            OverlayMouseLayout::ConfirmCloseTab {
                cancel_button,
                confirm_button,
            } => click_target(
                &[
                    (cancel_button, PromptMouseTarget::ConfirmCloseTabCancel),
                    (confirm_button, PromptMouseTarget::ConfirmCloseTabConfirm),
                ],
                column,
                row,
            ),
            OverlayMouseLayout::ConfirmStopTab {
                cancel_button,
                confirm_button,
            } => click_target(
                &[
                    (cancel_button, PromptMouseTarget::ConfirmStopTabCancel),
                    (confirm_button, PromptMouseTarget::ConfirmStopTabConfirm),
                ],
                column,
                row,
            ),
            OverlayMouseLayout::ConfirmRecreateWorkingCopy {
                cancel_button,
                confirm_button,
                checkbox,
            } => Self::checkbox_before_buttons_target(
                checkbox,
                &[
                    (
                        cancel_button,
                        PromptMouseTarget::ConfirmRecreateWorkingCopyCancel,
                    ),
                    (
                        confirm_button,
                        PromptMouseTarget::ConfirmRecreateWorkingCopyConfirm,
                    ),
                ],
                column,
                row,
            ),
            OverlayMouseLayout::ProjectActions {
                list,
                items,
                offset,
            } => Self::overlay_row_at(list, offset, items, column, row)
                .map(PromptMouseTarget::ProjectActionItem),
            OverlayMouseLayout::ChangeBaseBranch {
                input,
                list,
                items,
                offset,
            } => Self::searchable_overlay_target(
                SearchableOverlay {
                    input,
                    list,
                    items,
                    offset,
                },
                PromptMouseTarget::ChangeBaseBranchInput,
                PromptMouseTarget::ChangeBaseBranchItem,
                column,
                row,
            ),
            OverlayMouseLayout::ProjectInfo { close_button } => click_target(
                &[(close_button, PromptMouseTarget::ProjectInfoClose)],
                column,
                row,
            ),
            OverlayMouseLayout::ConfirmChangeBaseBranch {
                cancel_button,
                confirm_button,
            } => click_target(
                &[
                    (
                        cancel_button,
                        PromptMouseTarget::ConfirmChangeBaseBranchCancel,
                    ),
                    (
                        confirm_button,
                        PromptMouseTarget::ConfirmChangeBaseBranchConfirm,
                    ),
                ],
                column,
                row,
            ),
            OverlayMouseLayout::ConfirmCheckoutDefaultBranch {
                cancel_button,
                confirm_button,
            } => click_target(
                &[
                    (
                        cancel_button,
                        PromptMouseTarget::ConfirmCheckoutDefaultBranchCancel,
                    ),
                    (
                        confirm_button,
                        PromptMouseTarget::ConfirmCheckoutDefaultBranchConfirm,
                    ),
                ],
                column,
                row,
            ),
            OverlayMouseLayout::ConfirmDeleteProject {
                cancel_button,
                confirm_button,
            } => click_target(
                &[
                    (cancel_button, PromptMouseTarget::ConfirmDeleteProjectCancel),
                    (
                        confirm_button,
                        PromptMouseTarget::ConfirmDeleteProjectConfirm,
                    ),
                ],
                column,
                row,
            ),
            OverlayMouseLayout::ConfirmRemoveProject {
                cancel_button,
                confirm_button,
            } => click_target(
                &[
                    (cancel_button, PromptMouseTarget::ConfirmRemoveProjectCancel),
                    (
                        confirm_button,
                        PromptMouseTarget::ConfirmRemoveProjectConfirm,
                    ),
                ],
                column,
                row,
            ),
            OverlayMouseLayout::ConfirmDetachAgent {
                cancel_button,
                confirm_button,
            } => click_target(
                &[
                    (cancel_button, PromptMouseTarget::ConfirmDetachAgentCancel),
                    (confirm_button, PromptMouseTarget::ConfirmDetachAgentConfirm),
                ],
                column,
                row,
            ),
            OverlayMouseLayout::ConfirmDeleteMacro {
                cancel_button,
                delete_button,
            } => click_target(
                &[
                    (cancel_button, PromptMouseTarget::ConfirmDeleteMacroCancel),
                    (delete_button, PromptMouseTarget::ConfirmDeleteMacroConfirm),
                ],
                column,
                row,
            ),
            OverlayMouseLayout::ConfirmQuit {
                cancel_button,
                quit_button,
            } => click_target(
                &[
                    (cancel_button, PromptMouseTarget::ConfirmQuitCancel),
                    (quit_button, PromptMouseTarget::ConfirmQuitConfirm),
                ],
                column,
                row,
            ),
            OverlayMouseLayout::ConfirmDiscardFile {
                cancel_button,
                discard_button,
            } => click_target(
                &[
                    (cancel_button, PromptMouseTarget::ConfirmDiscardCancel),
                    (discard_button, PromptMouseTarget::ConfirmDiscardConfirm),
                ],
                column,
                row,
            ),
            OverlayMouseLayout::ConfirmCreateInitialCommit {
                cancel_button,
                create_button,
            } => click_target(
                &[
                    (
                        cancel_button,
                        PromptMouseTarget::ConfirmCreateInitialCommitCancel,
                    ),
                    (
                        create_button,
                        PromptMouseTarget::ConfirmCreateInitialCommitConfirm,
                    ),
                ],
                column,
                row,
            ),
            OverlayMouseLayout::ConfirmInitRepo {
                cancel_button,
                init_button,
            } => click_target(
                &[
                    (cancel_button, PromptMouseTarget::ConfirmInitRepoCancel),
                    (init_button, PromptMouseTarget::ConfirmInitRepoConfirm),
                ],
                column,
                row,
            ),
            OverlayMouseLayout::ConfirmNonDefaultBranch {
                cancel_button,
                add_button,
                checkbox,
            } => click_target(
                &[
                    (
                        cancel_button,
                        PromptMouseTarget::ConfirmNonDefaultBranchCancel,
                    ),
                    (add_button, PromptMouseTarget::ConfirmNonDefaultBranchAdd),
                ],
                column,
                row,
            )
            .or_else(|| {
                checkbox
                    .filter(|checkbox| contains_point(checkbox.rect, column, row))
                    .map(|checkbox| PromptMouseTarget::Checkbox(checkbox.id))
            }),
            OverlayMouseLayout::ConfirmUseExistingBranch {
                cancel_button,
                use_button,
            } => click_target(
                &[
                    (
                        cancel_button,
                        PromptMouseTarget::ConfirmUseExistingBranchCancel,
                    ),
                    (use_button, PromptMouseTarget::ConfirmUseExistingBranchUse),
                ],
                column,
                row,
            ),
            OverlayMouseLayout::ConfigReloadFailed {
                close_button,
                apply_button,
                checkbox,
            } => Self::checkbox_before_buttons_target(
                Some(checkbox),
                &[
                    (close_button, PromptMouseTarget::ConfigReloadFailedClose),
                    (apply_button, PromptMouseTarget::ConfigReloadFailedApply),
                ],
                column,
                row,
            ),
            OverlayMouseLayout::AddProjectFailed { ok_button } => click_target(
                &[(ok_button, PromptMouseTarget::AddProjectFailedOk)],
                column,
                row,
            ),
            OverlayMouseLayout::AgentInfo { close_button } => click_target(
                &[(close_button, PromptMouseTarget::AgentInfoClose)],
                column,
                row,
            ),
            OverlayMouseLayout::FirstLoad {
                primary_button,
                secondary_button,
                link,
            } => click_target(
                &[
                    (primary_button, PromptMouseTarget::FirstLoadPrimary),
                    (secondary_button, PromptMouseTarget::FirstLoadSecondary),
                ],
                column,
                row,
            )
            .or_else(|| {
                link.filter(|link| contains_point(*link, column, row))
                    .map(|_| PromptMouseTarget::FirstLoadLink)
            }),
            OverlayMouseLayout::PullRequestInput {
                input,
                choose_project,
            } => Self::pull_request_input_target(input, choose_project, column, row),
            OverlayMouseLayout::AttachPullRequestInput { input } => {
                contains_point(input, column, row)
                    .then_some(PromptMouseTarget::AttachPullRequestInput)
            }
            OverlayMouseLayout::NameStandaloneAgent {
                input,
                checkbox,
                use_existing,
            } => {
                if let Some(checkbox) = checkbox
                    && contains_point(checkbox.rect, column, row)
                {
                    Some(PromptMouseTarget::Checkbox(checkbox.id))
                } else if use_existing.is_some_and(|button| contains_point(button, column, row)) {
                    Some(PromptMouseTarget::NameStandaloneAgentUseExisting)
                } else {
                    contains_point(input, column, row)
                        .then_some(PromptMouseTarget::NameStandaloneAgentInput)
                }
            }
            OverlayMouseLayout::RenameSession { input, checkbox } => {
                Self::checkbox_before_buttons_target(
                    checkbox,
                    &[(input, PromptMouseTarget::RenameInput)],
                    column,
                    row,
                )
            }
            OverlayMouseLayout::NameNewAgent {
                input,
                checkbox,
                copy_checkbox,
                review_copy_checkbox,
            } => Self::name_new_agent_target(
                input,
                [checkbox, copy_checkbox, review_copy_checkbox],
                column,
                row,
            ),
            OverlayMouseLayout::CloneProject {
                address,
                destination,
                agent_name,
                checkbox,
                review_copy_checkbox,
                choose_existing,
            } => {
                for checkbox in [checkbox, review_copy_checkbox].into_iter().flatten() {
                    if contains_point(checkbox.rect, column, row) {
                        return Some(PromptMouseTarget::Checkbox(checkbox.id));
                    }
                }
                let mut targets = Vec::new();
                if let Some(address) = address {
                    targets.push((address, PromptMouseTarget::CloneAddressInput));
                }
                targets.push((destination, PromptMouseTarget::CloneDestinationInput));
                targets.push((agent_name, PromptMouseTarget::CloneAgentNameInput));
                if let Some(button) = choose_existing {
                    targets.push((button, PromptMouseTarget::CloneChooseExisting));
                }
                click_target(&targets, column, row)
            }
        }
    }

    fn fullscreen_mouse_target(&self, column: u16, row: u16) -> Option<MouseTarget> {
        self.mouse_layout
            .focused_term
            .filter(|rect| contains_point(*rect, column, row))
            .map(|_| MouseTarget::Center)
    }

    fn left_list_mouse_target(&self, column: u16, row: u16) -> Option<MouseTarget> {
        if !contains_point(self.mouse_layout.left_list, column, row) {
            return None;
        }
        if self.left_items().is_empty() {
            return Some(MouseTarget::LeftPane);
        }

        let relative_row = usize::from(row.saturating_sub(self.mouse_layout.left_list.y));
        let Some(&index) = self.mouse_layout.left_row_to_item.get(relative_row) else {
            return Some(MouseTarget::LeftPane);
        };
        if index >= self.left_items().len() || !self.is_selectable_left_item(index) {
            return Some(MouseTarget::LeftPane);
        }
        Some(MouseTarget::LeftRow(index))
    }

    /// The changes row drawn at `row` inside `area`: a scrolled list draws only a
    /// window of its rows, so the offset from the area's top is the window's, not
    /// the list's first rows.
    fn changes_row_at(&self, section: RightSection, area: Rect, row: u16) -> Option<usize> {
        let rows = self.changes_row_count(section);
        let start = match section {
            RightSection::Staged => self.staged_window_start,
            _ => self.unstaged_window_start,
        };
        let index = start.saturating_add(usize::from(row.saturating_sub(area.y)));
        (index < rows).then_some(index)
    }

    fn files_mouse_target(&self, column: u16, row: u16) -> Option<MouseTarget> {
        if let Some(area) = self.mouse_layout.files_search
            && contains_point(area, column, row)
        {
            return Some(MouseTarget::FilesSearch);
        }
        if let Some(area) = self.mouse_layout.unstaged_list
            && contains_point(area, column, row)
        {
            let file_index = self.changes_row_at(RightSection::Unstaged, area, row);
            return Some(MouseTarget::UnstagedFile(file_index));
        }
        if let Some(area) = self.mouse_layout.staged_list
            && contains_point(area, column, row)
        {
            let file_index = self.changes_row_at(RightSection::Staged, area, row);
            return Some(MouseTarget::StagedFile(file_index));
        }
        if let Some(area) = self.mouse_layout.commit_area
            && contains_point(area, column, row)
        {
            let target = if self
                .mouse_layout
                .commit_text_area
                .is_some_and(|text_area| contains_point(text_area, column, row))
            {
                MouseTarget::CommitText
            } else {
                MouseTarget::CommitChrome
            };
            return Some(target);
        }
        contains_point(self.mouse_layout.right, column, row).then_some(MouseTarget::FilesPane)
    }

    pub(super) fn mouse_target(&self, column: u16, row: u16) -> Option<MouseTarget> {
        if !matches!(self.fullscreen_overlay, FullscreenOverlay::None) {
            return self.fullscreen_mouse_target(column, row);
        }

        if let Some(target) = self.left_list_mouse_target(column, row) {
            return Some(target);
        }
        if contains_point(self.mouse_layout.left, column, row) {
            return Some(MouseTarget::LeftPane);
        }
        if let Some(target) = self.files_mouse_target(column, row) {
            return Some(target);
        }
        contains_point(self.mouse_layout.center, column, row).then_some(MouseTarget::Center)
    }

    pub(super) fn resize_drag_at_mouse(&self, column: u16, row: u16) -> Option<DraggedDivider> {
        let body = self.mouse_layout.body;
        if !contains_point(body, column, row) {
            return None;
        }

        let left_edge = self.mouse_layout.left.x + self.mouse_layout.left.width.saturating_sub(1);
        let center_left = self.mouse_layout.center.x;
        let center_right =
            self.mouse_layout.center.x + self.mouse_layout.center.width.saturating_sub(1);
        let right_left = self.mouse_layout.right.x;

        if !self.panes.left_collapsed && (column == left_edge || column == center_left) {
            return Some(DraggedDivider::Left);
        }

        if !self.panes.right_hidden && (column == center_right || column == right_left) {
            return Some(DraggedDivider::Right);
        }

        // The divider between an agent and its terminal dock.
        if self
            .mouse_layout
            .dock_divider
            .is_some_and(|divider| contains_point(divider, column, row))
        {
            return Some(DraggedDivider::Dock);
        }

        // Horizontal dividers inside the right pane: each hit zone extends a row
        // outward to cover its block's border, so it is at least three rows tall.

        // Between Unstaged and Staged.
        if let (Some(unstaged), Some(staged)) = (
            self.mouse_layout.unstaged_list,
            self.mouse_layout.staged_list,
        ) {
            let right = self.mouse_layout.right;
            let hit_top = unstaged.y + unstaged.height; // first row after unstaged content (border)
            let hit_bottom = staged.y.saturating_sub(1); // last row before staged content (border)
            if row >= hit_top
                && row <= hit_bottom
                && column >= right.x
                && column < right.x + right.width
            {
                return Some(DraggedDivider::Staged);
            }
        }

        // Between Staged Changes and Commit Message.
        // staged_list is an inner rect; commit_area is an outer rect (includes border).
        if let (Some(staged), Some(commit)) =
            (self.mouse_layout.staged_list, self.mouse_layout.commit_area)
        {
            let right = self.mouse_layout.right;
            let hit_top = staged.y + staged.height; // first row after staged content (border)
            let hit_bottom = commit.y; // top border row of commit block
            if row >= hit_top
                && row <= hit_bottom
                && column >= right.x
                && column < right.x + right.width
            {
                return Some(DraggedDivider::Commit);
            }
        }

        None
    }
}

#[cfg(test)]
mod tests {
    use super::super::*;
    use super::*;
    use crate::app::test_support::*;
    use crossterm::event::{MouseButton, MouseEventKind};
    use ratatui::layout::Rect;

    #[test]
    fn prompt_hit_testing_preserves_overlapping_control_precedence() {
        let mut app = test_app(default_bindings());
        let hit = Rect::new(10, 10, 5, 3);
        let checkbox = OverlayCheckbox {
            id: OverlayCheckboxId::DeleteAgentWorktree,
            rect: hit,
        };

        app.overlay_layout.active = OverlayMouseLayout::ConfirmDeleteAgent {
            branch_checkbox: None,
            other_branches_checkbox: None,
            cancel_button: hit,
            delete_button: hit,
            checkbox: Some(checkbox),
        };
        assert_eq!(
            app.prompt_mouse_target(11, 11),
            Some(PromptMouseTarget::Checkbox(
                OverlayCheckboxId::DeleteAgentWorktree
            ))
        );

        app.overlay_layout.active = OverlayMouseLayout::ConfirmNonDefaultBranch {
            cancel_button: hit,
            add_button: hit,
            checkbox: Some(OverlayCheckbox {
                id: OverlayCheckboxId::NonDefaultBranchCheckoutDefault,
                rect: hit,
            }),
        };
        assert_eq!(
            app.prompt_mouse_target(11, 11),
            Some(PromptMouseTarget::ConfirmNonDefaultBranchCancel)
        );

        app.overlay_layout.active = OverlayMouseLayout::EditMacros {
            name_input: hit,
            text_input: hit,
            surface_options: [hit; 3],
            cancel_button: hit,
            save_button: hit,
        };
        assert_eq!(
            app.prompt_mouse_target(11, 11),
            Some(PromptMouseTarget::MacroNameInput)
        );
    }

    #[test]
    fn main_mouse_target_preserves_surface_precedence_and_fullscreen_isolation() {
        let mut app = test_app(default_bindings());
        install_mouse_layout(&mut app);

        assert_eq!(app.mouse_target(2, 1), Some(MouseTarget::LeftRow(0)));

        let overlap = Rect::new(40, 4, 8, 4);
        app.mouse_layout.left_list = Rect::default();
        app.mouse_layout.left = Rect::default();
        app.mouse_layout.unstaged_list = Some(overlap);
        app.mouse_layout.staged_list = Some(overlap);
        app.mouse_layout.commit_area = Some(overlap);
        app.mouse_layout.commit_text_area = Some(overlap);
        app.mouse_layout.right = overlap;
        app.mouse_layout.center = overlap;
        app.engine
            .unstaged_files
            .push(changed_file("unstaged.txt", "M", 1, 0));
        app.engine
            .staged_files
            .push(changed_file("staged.txt", "M", 1, 0));
        assert_eq!(
            app.mouse_target(overlap.x, overlap.y),
            Some(MouseTarget::UnstagedFile(Some(0)))
        );
        app.mouse_layout.unstaged_list = None;
        assert_eq!(
            app.mouse_target(overlap.x, overlap.y),
            Some(MouseTarget::StagedFile(Some(0)))
        );
        app.mouse_layout.staged_list = None;
        assert_eq!(
            app.mouse_target(overlap.x, overlap.y),
            Some(MouseTarget::CommitText)
        );
        app.mouse_layout.commit_text_area = None;
        assert_eq!(
            app.mouse_target(overlap.x, overlap.y),
            Some(MouseTarget::CommitChrome)
        );
        app.mouse_layout.commit_area = None;
        assert_eq!(
            app.mouse_target(overlap.x, overlap.y),
            Some(MouseTarget::FilesPane)
        );

        app.fullscreen_overlay = FullscreenOverlay::Agent;
        app.mouse_layout.focused_term = Some(Rect::new(60, 5, 5, 5));
        assert_eq!(app.mouse_target(61, 6), Some(MouseTarget::Center));
        assert_eq!(app.mouse_target(overlap.x, overlap.y), None);
    }

    /// A scrolled changes list draws a window of its rows, so a click selects
    /// the file drawn under it rather than the one at the same offset from the
    /// list's first row.
    #[test]
    fn a_scrolled_changes_list_selects_the_file_drawn_under_the_click() {
        let mut app = test_app(default_bindings());
        install_mouse_layout(&mut app);
        let files = || {
            (0..20)
                .map(|index| changed_file(&format!("{index}.txt"), "M", 1, 0))
                .collect::<Vec<_>>()
        };
        app.engine.unstaged_files = files();
        app.engine.staged_files = files();
        app.focus = FocusPane::Files;
        app.right_section = RightSection::Unstaged;
        app.files_index = 10;
        // Six rows, scrolled so the selected tenth file is the window's bottom row.
        app.mouse_layout.unstaged_list = Some(Rect::new(78, 1, 21, 6));
        app.mouse_layout.staged_list = Some(Rect::new(78, 10, 21, 6));
        app.unstaged_window_start = 5;
        app.staged_window_start = 5;

        assert_eq!(
            app.mouse_target(79, 6),
            Some(MouseTarget::UnstagedFile(Some(10)))
        );
        assert_eq!(
            app.mouse_target(79, 1),
            Some(MouseTarget::UnstagedFile(Some(5)))
        );

        app.right_section = RightSection::Staged;
        assert_eq!(
            app.mouse_target(79, 15),
            Some(MouseTarget::StagedFile(Some(10)))
        );
    }

    /// A maximized agent draws no pane dividers, but the windowed layout's
    /// divider columns are still recorded. A click inside the maximized
    /// surface that happens to land on one of those columns must not start a
    /// resize drag on an invisible divider.
    #[test]
    fn click_inside_maximized_agent_starts_no_resize_drag() {
        let mut app = test_app(default_bindings());
        let mut terminal = test_terminal();
        draw_frame(&mut app, &mut terminal);

        // The windowed left divider column, as the real layout recorded it.
        let divider = app.mouse_layout.left.x + app.mouse_layout.left.width.saturating_sub(1);

        app.fullscreen_overlay = FullscreenOverlay::Agent;
        draw_frame(&mut app, &mut terminal);

        let term = app
            .mouse_layout
            .focused_term
            .expect("the maximized surface records its terminal area");
        assert!(
            divider >= term.x && divider < term.x + term.width,
            "the divider column must fall INSIDE the maximized surface or this test proves nothing"
        );
        let row = term.y + term.height / 2;

        app.handle_mouse(mouse(MouseEventKind::Down(MouseButton::Left), divider, row));

        assert!(
            app.mouse_drag.is_none(),
            "a click inside the maximized agent must not grab an invisible pane divider"
        );
        assert_eq!(
            app.fullscreen_overlay,
            FullscreenOverlay::Agent,
            "the click was inside, so the surface stays maximized"
        );
    }

    /// The maximized TERMINAL surface falls through the same arm, so it shares
    /// the invisible-divider bug.
    #[test]
    fn click_inside_maximized_terminal_starts_no_resize_drag() {
        let mut app = test_app(default_bindings());
        let mut terminal = test_terminal();
        draw_frame(&mut app, &mut terminal);
        let divider = app.mouse_layout.left.x + app.mouse_layout.left.width.saturating_sub(1);

        app.fullscreen_overlay = FullscreenOverlay::Terminal;
        draw_frame(&mut app, &mut terminal);

        let term = app
            .mouse_layout
            .focused_term
            .expect("the maximized terminal records its terminal area");
        let row = term.y + term.height / 2;

        app.handle_mouse(mouse(MouseEventKind::Down(MouseButton::Left), divider, row));

        assert!(
            app.mouse_drag.is_none(),
            "a click inside the maximized terminal must not grab an invisible pane divider"
        );
        assert_eq!(app.fullscreen_overlay, FullscreenOverlay::Terminal);
    }

    /// A click column maps to a character index by display width, so a click
    /// on a field holding CJK lands the caret on the glyph that was clicked,
    /// not up to three characters away from it.
    #[test]
    fn cursor_from_single_line_position_is_display_width_aware() {
        let area = Rect::new(0, 0, 40, 1);
        // Rendered as " 日本語abc" with prefix_width 1; the CJK glyphs are two
        // cells each, so the cells are:
        //   0 = pad, 1..2 = 日, 3..4 = 本, 5..6 = 語, 7 = a, 8 = b, 9 = c
        let text = "日本語abc";
        let at = |col: u16| cursor_from_single_line_position(text, area, 1, col);
        assert_eq!(at(1), 0, "first cell of 日 -> before 日");
        assert_eq!(at(2), 0, "second cell of 日 -> before 日");
        assert_eq!(at(3), "日".len(), "first cell of 本 -> before 本");
        assert_eq!(at(4), "日".len(), "second cell of 本 -> before 本");
        assert_eq!(at(5), "日本".len(), "first cell of 語 -> before 語");
        assert_eq!(at(7), "日本語".len(), "the letter a -> before a");
        assert_eq!(at(8), "日本語a".len(), "the letter b -> before b");
        assert_eq!(at(9), "日本語ab".len(), "the letter c -> before c");
        assert_eq!(at(30), text.len(), "past the end -> end of text");
    }

    #[test]
    fn cursor_from_single_line_position_handles_emoji() {
        let area = Rect::new(0, 0, 40, 1);
        let text = "🚀ab";
        let at = |col: u16| cursor_from_single_line_position(text, area, 1, col);
        assert_eq!(at(1), 0);
        assert_eq!(at(2), 0);
        assert_eq!(at(3), "🚀".len());
        assert_eq!(at(4), "🚀a".len());
        assert_eq!(at(99), text.len());

        // A ZWJ sequence is one two-cell glyph: the cell after it is the
        // next letter, never a position inside the sequence.
        let text = "👩\u{200d}💻ab";
        let at = |col: u16| cursor_from_single_line_position(text, area, 1, col);
        assert_eq!(at(1), 0);
        assert_eq!(at(2), 0);
        assert_eq!(at(3), "👩\u{200d}💻".len());
        assert_eq!(at(4), "👩\u{200d}💻a".len());
    }

    /// The row-to-item mapping for a list whose items are taller than one row.
    /// With `rows_per_item == 1` (every other overlay list) a row is an item;
    /// at 2 both of a run's lines resolve to that run.
    #[test]
    fn overlay_row_mapping_accounts_for_multi_row_items() {
        let list = Rect::new(10, 5, 30, 12);
        let at = |rows_per_item, row| {
            App::overlay_row_at_sized(list, 0, 3, rows_per_item, list.x + 1, row)
        };

        assert_eq!(at(1, list.y), Some(0));
        assert_eq!(at(1, list.y + 1), Some(1));
        assert_eq!(at(1, list.y + 2), Some(2));

        assert_eq!(at(2, list.y), Some(0), "a run's name line selects it");
        assert_eq!(
            at(2, list.y + 1),
            Some(0),
            "and so does its timestamp line, which must not select the NEXT run"
        );
        assert_eq!(
            at(2, list.y + 2),
            Some(1),
            "the second run starts two rows down"
        );
        assert_eq!(at(2, list.y + 5), Some(2));
        assert_eq!(
            at(2, list.y + 6),
            None,
            "and past the last run there is nothing to select"
        );

        // Scrolled: the offset counts ITEMS, not rows, on both paths.
        assert_eq!(
            App::overlay_row_at_sized(list, 4, 8, 2, list.x + 1, list.y + 2),
            Some(5)
        );
    }
    #[test]
    fn agent_rows_render_two_lines_and_clicks_map_on_both() {
        use crate::model::SessionStatus;
        use ratatui::Terminal;
        use ratatui::backend::TestBackend;

        let mut app = test_app(default_bindings());
        // Two active agents: two 3-line rows (name, metadata, spacer), no Inactive
        // tail, no scroll.
        let mut second = app.engine.sessions[0].clone();
        second.id = "session-2".to_string();
        second
            .workspace
            .as_managed_mut()
            .expect("managed test session")
            .branch_name = "second-branch".to_string();
        second.title = None;
        app.engine.sessions.push(second);
        let ids: Vec<String> = app.engine.sessions.iter().map(|s| s.id.clone()).collect();
        for id in &ids {
            app.engine.mark_session_status(id, SessionStatus::Active);
        }
        app.focus = FocusPane::Left;
        app.rebuild_left_items();

        let backend = TestBackend::new(120, 30);
        let mut terminal = Terminal::new(backend).expect("terminal");
        terminal
            .draw(|frame| app.render(frame))
            .expect("render frame");

        // Each agent occupies three consecutive rows in the click map.
        let map = &app.mouse_layout.left_row_to_item;
        assert_eq!(map.first().copied(), Some(0), "row 0 -> agent 0");
        assert_eq!(map.get(1).copied(), Some(0), "row 1 -> agent 0");
        assert_eq!(map.get(2).copied(), Some(0), "row 2 (spacer) -> agent 0");
        assert_eq!(map.get(3).copied(), Some(1), "row 3 -> agent 1");
        assert_eq!(map.get(4).copied(), Some(1), "row 4 -> agent 1");
        assert_eq!(map.get(5).copied(), Some(1), "row 5 (spacer) -> agent 1");

        // Line one carries the name; line two carries the state word.
        let rendered: String = terminal
            .backend()
            .buffer()
            .content
            .iter()
            .map(ratatui::buffer::Cell::symbol)
            .collect();
        assert!(
            rendered.contains("second-branch"),
            "agent name renders on line one: {rendered}"
        );
        assert!(
            rendered.contains("Idle"),
            "state word renders on line two: {rendered}"
        );

        // A click on ANY of the second agent's three rows resolves to that agent.
        let x = app.mouse_layout.left_list.x;
        let y0 = app.mouse_layout.left_list.y;
        assert_eq!(
            app.mouse_target(x, y0 + 3),
            Some(MouseTarget::LeftRow(1)),
            "click on agent 1's name line",
        );
        assert_eq!(
            app.mouse_target(x, y0 + 5),
            Some(MouseTarget::LeftRow(1)),
            "click on agent 1's spacer line",
        );
    }
}
