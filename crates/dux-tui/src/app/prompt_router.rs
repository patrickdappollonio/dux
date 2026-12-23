//! The modal entry point: form, monitoring, picker and notice keys, prompt and
//! button mouse dispatch, and the button target mapping.

use super::PromptMouseTarget;
use super::components::{ButtonPressedTarget, PressedButton};
use super::macros::configure_focus;
use super::overlay_dismiss;
use super::settings::provider_picker_kind;
use super::{
    App, ClickCount, CloneProjectFocus, ConfigureFieldFocus, ConfirmAnswer,
    ConfirmNonDefaultBranchFocus, FirstLoadButton, KillRunningFooterAction, MacroEditFocus,
    MouseClickTarget, PressPlace, PromptState, StartupCommandLogFocus, pick_project_matches,
};
use anyhow::Result;
use crossterm::event::{KeyEvent, MouseButton, MouseEvent, MouseEventKind};

impl ButtonPressedTarget {
    /// Map a hit-tested prompt target to its button-press identifier; `None` for
    /// non-button targets (text inputs, list rows, checkboxes), which arm on Down.
    #[expect(
        clippy::too_many_lines,
        reason = "one short arm per prompt mouse target, naming the button it presses"
    )]
    fn from_prompt_target(target: PromptMouseTarget) -> Option<Self> {
        match target {
            PromptMouseTarget::PullRequestChooseProject => {
                Some(ButtonPressedTarget::PullRequestChooseProject)
            }
            PromptMouseTarget::NameStandaloneAgentUseExisting => {
                Some(ButtonPressedTarget::StandaloneUseExistingFolder)
            }
            PromptMouseTarget::CloneChooseExisting => {
                Some(ButtonPressedTarget::CloneChooseExisting)
            }
            PromptMouseTarget::RuntimeKillCancel => Some(ButtonPressedTarget::RuntimeKillCancel),
            PromptMouseTarget::RuntimeKillHovered => Some(ButtonPressedTarget::RuntimeKillHovered),
            PromptMouseTarget::RuntimeKillSelected => {
                Some(ButtonPressedTarget::RuntimeKillSelected)
            }
            PromptMouseTarget::RuntimeKillVisible => Some(ButtonPressedTarget::RuntimeKillVisible),
            PromptMouseTarget::ConfirmKillCancel => Some(ButtonPressedTarget::ConfirmKillCancel),
            PromptMouseTarget::StopProgramsKeep => Some(ButtonPressedTarget::StopProgramsKeep),
            PromptMouseTarget::StopProgramsStop => Some(ButtonPressedTarget::StopProgramsStop),
            PromptMouseTarget::ConfirmKillConfirm => Some(ButtonPressedTarget::ConfirmKillConfirm),
            PromptMouseTarget::ConfirmDeleteCancel => {
                Some(ButtonPressedTarget::ConfirmDeleteCancel)
            }
            PromptMouseTarget::ConfirmDeleteConfirm => {
                Some(ButtonPressedTarget::ConfirmDeleteConfirm)
            }
            PromptMouseTarget::ConfirmDeleteWorktreeCancel => {
                Some(ButtonPressedTarget::ConfirmDeleteWorktreeCancel)
            }
            PromptMouseTarget::ConfirmDeleteWorktreeConfirm => {
                Some(ButtonPressedTarget::ConfirmDeleteWorktreeConfirm)
            }
            PromptMouseTarget::ConfirmDeleteLeftoverFolderCancel => {
                Some(ButtonPressedTarget::ConfirmDeleteLeftoverFolderCancel)
            }
            PromptMouseTarget::ConfirmDeleteLeftoverFolderConfirm => {
                Some(ButtonPressedTarget::ConfirmDeleteLeftoverFolderConfirm)
            }
            PromptMouseTarget::ConfirmDeleteTerminalCancel => {
                Some(ButtonPressedTarget::ConfirmDeleteTerminalCancel)
            }
            PromptMouseTarget::ConfirmDeleteTerminalConfirm => {
                Some(ButtonPressedTarget::ConfirmDeleteTerminalConfirm)
            }
            PromptMouseTarget::ConfirmCloseTabCancel => {
                Some(ButtonPressedTarget::ConfirmCloseTabCancel)
            }
            PromptMouseTarget::ConfirmCloseTabConfirm => {
                Some(ButtonPressedTarget::ConfirmCloseTabConfirm)
            }
            PromptMouseTarget::ConfirmStopTabCancel => {
                Some(ButtonPressedTarget::ConfirmStopTabCancel)
            }
            PromptMouseTarget::ConfirmStopTabConfirm => {
                Some(ButtonPressedTarget::ConfirmStopTabConfirm)
            }
            PromptMouseTarget::ConfirmDetachAgentCancel => {
                Some(ButtonPressedTarget::ConfirmDetachAgentCancel)
            }
            PromptMouseTarget::ConfirmDetachAgentConfirm => {
                Some(ButtonPressedTarget::ConfirmDetachAgentConfirm)
            }
            PromptMouseTarget::ConfirmRecreateWorkingCopyCancel => {
                Some(ButtonPressedTarget::ConfirmRecreateWorkingCopyCancel)
            }
            PromptMouseTarget::ConfirmRecreateWorkingCopyConfirm => {
                Some(ButtonPressedTarget::ConfirmRecreateWorkingCopyConfirm)
            }
            PromptMouseTarget::ConfirmCheckoutDefaultBranchCancel => {
                Some(ButtonPressedTarget::ConfirmCheckoutDefaultBranchCancel)
            }
            PromptMouseTarget::ConfirmCheckoutDefaultBranchConfirm => {
                Some(ButtonPressedTarget::ConfirmCheckoutDefaultBranchConfirm)
            }
            PromptMouseTarget::ConfirmDeleteProjectCancel => {
                Some(ButtonPressedTarget::ConfirmDeleteProjectCancel)
            }
            PromptMouseTarget::ConfirmDeleteProjectConfirm => {
                Some(ButtonPressedTarget::ConfirmDeleteProjectConfirm)
            }
            PromptMouseTarget::ConfirmRemoveProjectCancel => {
                Some(ButtonPressedTarget::ConfirmRemoveProjectCancel)
            }
            PromptMouseTarget::ConfirmRemoveProjectConfirm => {
                Some(ButtonPressedTarget::ConfirmRemoveProjectConfirm)
            }
            PromptMouseTarget::ConfirmDeleteMacroCancel => {
                Some(ButtonPressedTarget::ConfirmDeleteMacroCancel)
            }
            PromptMouseTarget::ConfirmDeleteMacroConfirm => {
                Some(ButtonPressedTarget::ConfirmDeleteMacroConfirm)
            }
            PromptMouseTarget::MacroCancel => Some(ButtonPressedTarget::EditMacroCancel),
            PromptMouseTarget::MacroSave => Some(ButtonPressedTarget::EditMacroSave),
            PromptMouseTarget::ConfigureFieldCancel => {
                Some(ButtonPressedTarget::ConfigureFieldCancel)
            }
            PromptMouseTarget::ConfigureFieldSave => Some(ButtonPressedTarget::ConfigureFieldSave),
            PromptMouseTarget::ConfirmQuitCancel => Some(ButtonPressedTarget::ConfirmQuitCancel),
            PromptMouseTarget::ConfirmQuitConfirm => Some(ButtonPressedTarget::ConfirmQuitConfirm),
            PromptMouseTarget::ConfirmDiscardCancel => {
                Some(ButtonPressedTarget::ConfirmDiscardCancel)
            }
            PromptMouseTarget::ConfirmDiscardConfirm => {
                Some(ButtonPressedTarget::ConfirmDiscardConfirm)
            }
            PromptMouseTarget::ConfirmCreateInitialCommitCancel => {
                Some(ButtonPressedTarget::ConfirmCreateInitialCommitCancel)
            }
            PromptMouseTarget::ConfirmCreateInitialCommitConfirm => {
                Some(ButtonPressedTarget::ConfirmCreateInitialCommitConfirm)
            }
            PromptMouseTarget::ConfirmInitRepoCancel => {
                Some(ButtonPressedTarget::ConfirmInitRepoCancel)
            }
            PromptMouseTarget::ConfirmInitRepoConfirm => {
                Some(ButtonPressedTarget::ConfirmInitRepoConfirm)
            }
            PromptMouseTarget::ConfirmNonDefaultBranchCancel => {
                Some(ButtonPressedTarget::ConfirmNonDefaultBranchCancel)
            }
            PromptMouseTarget::ConfirmNonDefaultBranchAdd => {
                Some(ButtonPressedTarget::ConfirmNonDefaultBranchAdd)
            }
            PromptMouseTarget::ConfirmUseExistingBranchCancel => {
                Some(ButtonPressedTarget::ConfirmUseExistingBranchCancel)
            }
            PromptMouseTarget::ConfirmUseExistingBranchUse => {
                Some(ButtonPressedTarget::ConfirmUseExistingBranchUse)
            }
            PromptMouseTarget::ConfigReloadFailedClose => {
                Some(ButtonPressedTarget::ConfigReloadFailedClose)
            }
            PromptMouseTarget::ConfigReloadFailedApply => {
                Some(ButtonPressedTarget::ConfigReloadFailedApply)
            }
            PromptMouseTarget::AddProjectFailedOk => Some(ButtonPressedTarget::AddProjectFailedOk),
            PromptMouseTarget::AgentInfoClose => Some(ButtonPressedTarget::AgentInfoClose),
            PromptMouseTarget::ProjectInfoClose => Some(ButtonPressedTarget::ProjectInfoClose),
            PromptMouseTarget::ConfirmChangeBaseBranchCancel => {
                Some(ButtonPressedTarget::ConfirmChangeBaseBranchCancel)
            }
            PromptMouseTarget::ConfirmChangeBaseBranchConfirm => {
                Some(ButtonPressedTarget::ConfirmChangeBaseBranchConfirm)
            }
            PromptMouseTarget::FirstLoadPrimary => Some(ButtonPressedTarget::FirstLoadPrimary),
            PromptMouseTarget::FirstLoadSecondary => Some(ButtonPressedTarget::FirstLoadSecondary),
            PromptMouseTarget::FirstLoadLink => Some(ButtonPressedTarget::FirstLoadLink),
            PromptMouseTarget::StartupCommandLogsClose => {
                Some(ButtonPressedTarget::StartupCommandLogsClose)
            }
            PromptMouseTarget::CommandInput
            | PromptMouseTarget::CommandItem(_)
            | PromptMouseTarget::BrowseProjectInput
            | PromptMouseTarget::PickProjectInput
            | PromptMouseTarget::StartupCommandLogsInput
            | PromptMouseTarget::BrowseProjectItem(_)
            | PromptMouseTarget::StandaloneChooserInput
            | PromptMouseTarget::StandaloneChooserItem(_)
            | PromptMouseTarget::PickEditorItem(_)
            | PromptMouseTarget::PickProjectWorktreeItem(_)
            | PromptMouseTarget::ManageWorktreeItem(_)
            | PromptMouseTarget::LeftoverFolderActionItem(_)
            | PromptMouseTarget::OwnWorktreeActionItem(_)
            | PromptMouseTarget::PickProjectItem(_)
            | PromptMouseTarget::ProjectActionItem(_)
            | PromptMouseTarget::ChangeBaseBranchInput
            | PromptMouseTarget::ChangeBaseBranchItem(_)
            | PromptMouseTarget::StartupCommandLogItem(_)
            | PromptMouseTarget::StartupCommandInput
            | PromptMouseTarget::ChangeThemeItem(_)
            | PromptMouseTarget::ChangeAgentProviderItem(_)
            | PromptMouseTarget::ChangeDefaultProviderItem(_)
            | PromptMouseTarget::ChangeProjectDefaultProviderItem(_)
            | PromptMouseTarget::SetTailscaleModeItem(_)
            | PromptMouseTarget::PullRequestItem(_)
            | PromptMouseTarget::RuntimeKillInput
            | PromptMouseTarget::RuntimeKillItem(_)
            | PromptMouseTarget::Checkbox(_)
            | PromptMouseTarget::RenameInput
            | PromptMouseTarget::NameNewAgentInput
            | PromptMouseTarget::CloneAddressInput
            | PromptMouseTarget::CloneDestinationInput
            | PromptMouseTarget::CloneAgentNameInput
            | PromptMouseTarget::PullRequestInput
            | PromptMouseTarget::AttachPullRequestInput
            | PromptMouseTarget::NameStandaloneAgentInput
            | PromptMouseTarget::MacroNameInput
            | PromptMouseTarget::MacroTextInput
            | PromptMouseTarget::MacroSurfaceOption(_)
            | PromptMouseTarget::MacroListItem(_) => None,
        }
    }
}

impl App {
    fn handle_form_prompt_key(&mut self, key: KeyEvent) -> Result<Option<bool>> {
        if matches!(self.prompt, PromptState::EditMacros { .. }) {
            self.handle_edit_macros_key(key);
            return Ok(Some(false));
        }
        if let Some(exit) = self.handle_pull_request_input_prompt_key(key) {
            return Ok(Some(exit));
        }
        if let Some(exit) = self.handle_attach_pull_request_input_prompt_key(key) {
            return Ok(Some(exit));
        }
        if let Some(exit) = self.handle_name_new_agent_prompt_key(key)? {
            return Ok(Some(exit));
        }
        if let Some(exit) = self.handle_clone_project_prompt_key(key) {
            return Ok(Some(exit));
        }
        if let Some(exit) = self.handle_name_standalone_agent_prompt_key(key) {
            return Ok(Some(exit));
        }
        Ok(self.handle_rename_session_prompt_key(key))
    }

    fn handle_monitoring_prompt_key(&mut self, key: KeyEvent) -> Option<bool> {
        if let Some(exit) = self.handle_resource_monitor_prompt_key(key) {
            return Some(exit);
        }
        self.handle_debug_input_prompt_key(key)
    }

    fn handle_picker_prompt_key(&mut self, key: KeyEvent) -> Result<Option<bool>> {
        if let Some(exit) = self.handle_command_palette_prompt_key(key) {
            return Ok(Some(exit));
        }
        if let Some(exit) = self.handle_kill_running_prompt_key(key) {
            return Ok(Some(exit));
        }
        if let Some(exit) = self.handle_project_browser_prompt_key(key) {
            return Ok(Some(exit));
        }
        if let Some(exit) = self.handle_pick_editor_prompt_key(key) {
            return Ok(Some(exit));
        }
        if let Some(exit) = self.handle_manage_worktrees_prompt_key(key) {
            return Ok(Some(exit));
        }
        if let Some(exit) = self.handle_leftover_folder_actions_prompt_key(key) {
            return Ok(Some(exit));
        }
        if let Some(exit) = self.handle_own_worktree_actions_prompt_key(key) {
            return Ok(Some(exit));
        }
        if let Some(exit) = self.handle_pick_project_worktree_prompt_key(key) {
            return Ok(Some(exit));
        }
        if let Some(exit) = self.handle_pick_project_prompt_key(key)? {
            return Ok(Some(exit));
        }
        if let Some(exit) = self.handle_project_actions_prompt_key(key)? {
            return Ok(Some(exit));
        }
        if let Some(exit) = self.handle_change_base_branch_prompt_key(key) {
            return Ok(Some(exit));
        }
        if let Some(which) = provider_picker_kind(&self.prompt) {
            return Ok(Some(self.handle_provider_picker_key(key, which)));
        }
        if let Some(exit) = self.handle_set_tailscale_mode_prompt_key(key) {
            return Ok(Some(exit));
        }
        if let Some(exit) = self.handle_pull_requests_prompt_key(key) {
            return Ok(Some(exit));
        }
        if let Some(exit) = self.handle_change_theme_prompt_key(key) {
            return Ok(Some(exit));
        }
        Ok(self.handle_startup_logs_prompt_key(key))
    }

    fn handle_notice_prompt_key(&mut self, key: KeyEvent) -> Option<bool> {
        if let Some(exit) = self.handle_config_reload_failed_prompt_key(key) {
            return Some(exit);
        }
        if let Some(exit) = self.handle_add_project_failed_prompt_key(key) {
            return Some(exit);
        }
        if let Some(exit) = self.handle_first_load_prompt_key(key) {
            return Some(exit);
        }
        if let Some(exit) = self.handle_project_info_prompt_key(key) {
            return Some(exit);
        }
        self.handle_agent_info_prompt_key(key)
    }

    pub(super) fn handle_prompt_key(&mut self, key: KeyEvent) -> Result<bool> {
        let result = self.dispatch_prompt_key(key);
        // A key that closed or replaced a Confirm dialog takes its body scroll
        // with it, before any frame is drawn.
        self.forget_confirm_scroll_of_a_closed_dialog();
        result
    }

    fn dispatch_prompt_key(&mut self, key: KeyEvent) -> Result<bool> {
        // Any keystroke cancels a held mouse press, preventing its release from
        // firing an action after the user has switched to the keyboard.
        self.pressed_button = None;

        // A Confirm dialog whose body is taller than the screen scrolls it
        // first; one that fits keeps every key it had.
        if self.scroll_confirm_body_for(&key) {
            return Ok(false);
        }

        if let Some(should_exit) = self.handle_monitoring_prompt_key(key) {
            return Ok(should_exit);
        }

        if let Some(should_exit) = self.handle_picker_prompt_key(key)? {
            return Ok(should_exit);
        }

        if let Some(focus) = configure_focus(&self.prompt) {
            return self.handle_configure_modal_key(key, focus);
        }

        if let Some(should_exit) = self.handle_notice_prompt_key(key) {
            return Ok(should_exit);
        }

        if let Some(should_exit) = self.handle_confirmation_prompt_key(key) {
            return Ok(should_exit);
        }

        if let Some(should_exit) = self.handle_form_prompt_key(key)? {
            return Ok(should_exit);
        }

        Ok(false)
    }

    fn handle_prompt_mouse_down(&mut self, mouse: MouseEvent) -> bool {
        let Some(target) = self.prompt_mouse_target(mouse.column, mouse.row) else {
            self.dismiss_prompt_on_outside_click(mouse);
            return false;
        };
        if let Some(button) = ButtonPressedTarget::from_prompt_target(target) {
            self.pressed_button = Some(PressedButton {
                target: button,
                inside: true,
            });
            false
        } else {
            self.dispatch_prompt_target_action(target, mouse)
        }
    }

    fn handle_prompt_mouse_drag(&mut self, mouse: MouseEvent) {
        let Some(target) = self.pressed_button.map(|pressed| pressed.target) else {
            return;
        };
        let still_inside = match self.prompt_mouse_target(mouse.column, mouse.row) {
            Some(candidate) => ButtonPressedTarget::from_prompt_target(candidate) == Some(target),
            None => false,
        };
        if let Some(pressed) = self.pressed_button.as_mut() {
            pressed.inside = still_inside;
        }
    }

    fn handle_prompt_mouse_up(&mut self, mouse: MouseEvent) -> bool {
        let Some(pressed) = self.pressed_button.take() else {
            return false;
        };
        let still_inside = match self.prompt_mouse_target(mouse.column, mouse.row) {
            Some(target) => ButtonPressedTarget::from_prompt_target(target) == Some(pressed.target),
            None => false,
        };
        if still_inside {
            self.activate_button(pressed.target)
        } else {
            false
        }
    }

    pub(super) fn handle_prompt_mouse(&mut self, mouse: MouseEvent) -> bool {
        let exit = self.dispatch_prompt_mouse(mouse);
        // A click that closed or replaced a Confirm dialog takes its body
        // scroll with it, before any frame is drawn.
        self.forget_confirm_scroll_of_a_closed_dialog();
        exit
    }

    fn dispatch_prompt_mouse(&mut self, mouse: MouseEvent) -> bool {
        if let Some(result) = self.handle_first_load_prompt_mouse(mouse) {
            return result;
        }
        if let Some(result) = self.handle_confirm_body_wheel(mouse) {
            return result;
        }
        let outside_press =
            if overlay_dismiss::click_outside_frame(self.overlay_layout.frame.get(), mouse) {
                PressPlace::Outside
            } else {
                PressPlace::Inside
            };
        if let Some(result) = self.handle_resource_monitor_mouse(mouse, outside_press) {
            return result;
        }
        if let Some(result) = self.handle_debug_input_mouse(mouse, outside_press) {
            return result;
        }
        if let Some(result) = self.handle_startup_command_logs_mouse(mouse) {
            return result;
        }
        if let Some(result) = self.handle_project_lists_wheel(mouse) {
            return result;
        }

        if matches!(self.prompt, PromptState::None) {
            self.pressed_button = None;
            return false;
        }

        match mouse.kind {
            MouseEventKind::Down(MouseButton::Left) => self.handle_prompt_mouse_down(mouse),
            MouseEventKind::Drag(MouseButton::Left) => {
                self.handle_prompt_mouse_drag(mouse);
                false
            }
            MouseEventKind::Up(MouseButton::Left) => self.handle_prompt_mouse_up(mouse),
            _ => false,
        }
    }

    #[expect(
        clippy::too_many_lines,
        reason = "one short arm per prompt mouse target, each handing it to the method that acts on it"
    )]
    pub(super) fn dispatch_prompt_target_action(
        &mut self,
        target: PromptMouseTarget,
        mouse: MouseEvent,
    ) -> bool {
        match target {
            PromptMouseTarget::CommandInput => {
                self.set_command_palette_cursor_from_mouse(mouse.column);
            }
            PromptMouseTarget::CommandItem(index) => {
                self.click_command_palette_item(index);
            }
            PromptMouseTarget::BrowseProjectInput => {
                self.set_browser_input_cursor_from_mouse(mouse.column);
            }
            PromptMouseTarget::PickProjectInput => {
                self.set_pick_project_filter_cursor_from_mouse(mouse.column);
            }
            PromptMouseTarget::StartupCommandLogsInput => {
                self.set_startup_command_logs_filter_cursor_from_mouse(mouse.column);
            }
            PromptMouseTarget::BrowseProjectItem(index) => {
                self.click_browse_project_item(index);
            }
            PromptMouseTarget::StandaloneChooserInput => {
                self.set_standalone_chooser_filter_cursor_from_mouse(mouse.column);
            }
            PromptMouseTarget::StandaloneChooserItem(index) => {
                self.click_standalone_chooser_item(index);
            }
            PromptMouseTarget::PickEditorItem(index) => {
                self.click_editor_item(index);
            }
            PromptMouseTarget::PickProjectWorktreeItem(index) => {
                self.click_project_worktree_item(index);
            }
            PromptMouseTarget::ManageWorktreeItem(index) => {
                self.click_manage_worktree_item(index);
            }
            PromptMouseTarget::LeftoverFolderActionItem(index) => {
                self.click_leftover_folder_action_item(index);
            }
            PromptMouseTarget::OwnWorktreeActionItem(index) => {
                self.click_own_worktree_action_item(index);
            }
            PromptMouseTarget::PickProjectItem(index) => {
                self.click_project_picker_item(index);
            }
            PromptMouseTarget::ProjectActionItem(index) => {
                let double_click =
                    if self.register_mouse_click(MouseClickTarget::CommandPalette, Some(index)) {
                        ClickCount::Double
                    } else {
                        ClickCount::Single
                    };
                self.click_project_action_row(index, double_click);
            }
            PromptMouseTarget::ChangeBaseBranchInput => {
                self.set_change_base_branch_filter_cursor_from_mouse(mouse.column);
            }
            PromptMouseTarget::ChangeBaseBranchItem(index) => {
                let double_click =
                    if self.register_mouse_click(MouseClickTarget::CommandPalette, Some(index)) {
                        ClickCount::Double
                    } else {
                        ClickCount::Single
                    };
                self.click_change_base_branch_row(index, double_click);
            }
            PromptMouseTarget::StartupCommandLogItem(index) => {
                self.click_startup_command_log_item(index);
            }
            PromptMouseTarget::SetTailscaleModeItem(index) => {
                self.click_tailscale_mode_item(index);
            }
            PromptMouseTarget::PullRequestItem(index) => {
                self.click_pull_request_item(index);
            }
            PromptMouseTarget::ChangeThemeItem(index) => {
                self.click_theme_item(index);
            }
            PromptMouseTarget::ChangeAgentProviderItem(index) => {
                self.click_agent_provider_item(index);
            }
            PromptMouseTarget::ChangeDefaultProviderItem(index) => {
                self.click_default_provider_item(index);
            }
            PromptMouseTarget::ChangeProjectDefaultProviderItem(index) => {
                self.click_project_default_provider_item(index);
            }
            PromptMouseTarget::RuntimeKillInput => {
                self.set_kill_running_search_cursor_from_mouse(mouse.column);
            }
            PromptMouseTarget::RuntimeKillItem(index) => {
                self.set_kill_running_hovered(index);
                self.toggle_hovered_kill_running_selection();
            }
            PromptMouseTarget::Checkbox(checkbox_id) => {
                self.toggle_overlay_checkbox(checkbox_id);
            }
            PromptMouseTarget::RenameInput => {
                self.set_rename_cursor_from_mouse(mouse.column);
            }
            PromptMouseTarget::NameNewAgentInput => {
                self.set_name_new_agent_cursor_from_mouse(mouse.column);
            }
            PromptMouseTarget::CloneAddressInput => {
                self.set_clone_cursor_from_mouse(CloneProjectFocus::Address, mouse.column);
            }
            PromptMouseTarget::CloneDestinationInput => {
                self.set_clone_cursor_from_mouse(CloneProjectFocus::Destination, mouse.column);
            }
            PromptMouseTarget::CloneAgentNameInput => {
                self.set_clone_cursor_from_mouse(CloneProjectFocus::AgentName, mouse.column);
            }
            PromptMouseTarget::PullRequestInput => {
                self.set_pull_request_cursor_from_mouse(mouse.column);
            }
            PromptMouseTarget::AttachPullRequestInput => {
                self.set_attach_pull_request_cursor_from_mouse(mouse.column);
            }
            PromptMouseTarget::NameStandaloneAgentInput => {
                self.set_standalone_name_cursor_from_mouse(mouse.column);
            }
            PromptMouseTarget::PullRequestChooseProject
            | PromptMouseTarget::NameStandaloneAgentUseExisting => {}
            PromptMouseTarget::StartupCommandInput => {
                self.click_startup_command_input(mouse);
            }
            PromptMouseTarget::MacroNameInput => {
                self.focus_macro_edit_control(MacroEditFocus::Name);
                self.set_macro_name_cursor_from_mouse(mouse.column);
            }
            PromptMouseTarget::MacroTextInput => {
                self.click_macro_text_input(mouse);
            }
            PromptMouseTarget::MacroListItem(index) => {
                self.click_macro_list_item(index);
            }
            PromptMouseTarget::MacroSurfaceOption(index) => {
                self.click_macro_surface_option(index);
            }
            PromptMouseTarget::RuntimeKillCancel
            | PromptMouseTarget::RuntimeKillHovered
            | PromptMouseTarget::RuntimeKillSelected
            | PromptMouseTarget::RuntimeKillVisible
            | PromptMouseTarget::ConfirmKillCancel
            | PromptMouseTarget::ConfirmKillConfirm
            | PromptMouseTarget::StopProgramsKeep
            | PromptMouseTarget::StopProgramsStop
            | PromptMouseTarget::ConfirmDeleteCancel
            | PromptMouseTarget::ConfirmDeleteConfirm
            | PromptMouseTarget::ConfirmDeleteWorktreeCancel
            | PromptMouseTarget::ConfirmDeleteWorktreeConfirm
            | PromptMouseTarget::ConfirmDeleteLeftoverFolderCancel
            | PromptMouseTarget::ConfirmDeleteLeftoverFolderConfirm
            | PromptMouseTarget::ConfirmDeleteTerminalCancel
            | PromptMouseTarget::ConfirmDeleteTerminalConfirm
            | PromptMouseTarget::ConfirmCloseTabCancel
            | PromptMouseTarget::ConfirmCloseTabConfirm
            | PromptMouseTarget::ConfirmStopTabCancel
            | PromptMouseTarget::ConfirmStopTabConfirm
            | PromptMouseTarget::ConfirmDetachAgentCancel
            | PromptMouseTarget::ConfirmDetachAgentConfirm
            | PromptMouseTarget::ConfirmRecreateWorkingCopyCancel
            | PromptMouseTarget::ConfirmRecreateWorkingCopyConfirm
            | PromptMouseTarget::ConfirmCheckoutDefaultBranchCancel
            | PromptMouseTarget::ConfirmCheckoutDefaultBranchConfirm
            | PromptMouseTarget::ConfirmDeleteProjectCancel
            | PromptMouseTarget::ConfirmDeleteProjectConfirm
            | PromptMouseTarget::ConfirmRemoveProjectCancel
            | PromptMouseTarget::ConfirmRemoveProjectConfirm
            | PromptMouseTarget::ConfirmDeleteMacroCancel
            | PromptMouseTarget::ConfirmDeleteMacroConfirm
            | PromptMouseTarget::MacroCancel
            | PromptMouseTarget::MacroSave
            | PromptMouseTarget::ConfigureFieldCancel
            | PromptMouseTarget::ConfigureFieldSave
            | PromptMouseTarget::CloneChooseExisting
            | PromptMouseTarget::ConfirmQuitCancel
            | PromptMouseTarget::ConfirmQuitConfirm
            | PromptMouseTarget::ConfirmDiscardCancel
            | PromptMouseTarget::ConfirmDiscardConfirm
            | PromptMouseTarget::ConfirmCreateInitialCommitCancel
            | PromptMouseTarget::ConfirmCreateInitialCommitConfirm
            | PromptMouseTarget::ConfirmInitRepoCancel
            | PromptMouseTarget::ConfirmInitRepoConfirm
            | PromptMouseTarget::ConfirmNonDefaultBranchCancel
            | PromptMouseTarget::ConfirmNonDefaultBranchAdd
            | PromptMouseTarget::ConfirmUseExistingBranchCancel
            | PromptMouseTarget::ConfirmUseExistingBranchUse
            | PromptMouseTarget::ConfigReloadFailedClose
            | PromptMouseTarget::ConfigReloadFailedApply
            | PromptMouseTarget::AddProjectFailedOk
            | PromptMouseTarget::AgentInfoClose
            | PromptMouseTarget::ProjectInfoClose
            | PromptMouseTarget::ConfirmChangeBaseBranchCancel
            | PromptMouseTarget::ConfirmChangeBaseBranchConfirm
            | PromptMouseTarget::FirstLoadPrimary
            | PromptMouseTarget::FirstLoadSecondary
            | PromptMouseTarget::FirstLoadLink
            | PromptMouseTarget::StartupCommandLogsClose => {
                debug_assert!(
                    false,
                    "button target {target:?} should be dispatched via activate_button, not \
                     dispatch_prompt_target_action"
                );
            }
        }

        false
    }

    pub(super) fn click_project_picker_item(&mut self, index: usize) {
        let double_click = self.register_mouse_click(MouseClickTarget::CommandPalette, Some(index));
        if let PromptState::PickProject { entries, list, .. } = &mut self.prompt {
            let visible_items = list.visible_indices(entries, pick_project_matches).len();
            if index < visible_items {
                list.selected = index;
            }
        }
        if double_click && let Err(err) = self.confirm_project_chooser_selection() {
            self.set_error(format!("{err:#}"));
        }
    }

    /// Fire the action for a button pressed and released over its own bounds.
    #[expect(
        clippy::too_many_lines,
        reason = "one short arm per button, each handing it to the method that acts on it"
    )]
    fn activate_button(&mut self, button: ButtonPressedTarget) -> bool {
        match button {
            // Neither card is a modal, so neither rides `App::pressed_button`;
            // each has its own press field and handler owning the gesture.
            ButtonPressedTarget::TakeOverCard
            | ButtonPressedTarget::DormantTabCard
            | ButtonPressedTarget::DormantCardNewConversation
            | ButtonPressedTarget::DormantCardGoToTab => false,
            ButtonPressedTarget::PullRequestChooseProject => {
                self.open_pull_request_project_picker();
                false
            }
            ButtonPressedTarget::StandaloneUseExistingFolder => {
                self.open_standalone_agent_browser();
                false
            }
            ButtonPressedTarget::CloneChooseExisting => {
                self.choose_existing_project_from_clone_form();
                false
            }
            ButtonPressedTarget::RuntimeKillCancel => {
                self.execute_kill_running_footer_action(KillRunningFooterAction::Cancel);
                false
            }
            ButtonPressedTarget::RuntimeKillHovered => {
                self.execute_kill_running_footer_action(KillRunningFooterAction::Hovered);
                false
            }
            ButtonPressedTarget::RuntimeKillSelected => {
                self.execute_kill_running_footer_action(KillRunningFooterAction::Selected);
                false
            }
            ButtonPressedTarget::RuntimeKillVisible => {
                self.execute_kill_running_footer_action(KillRunningFooterAction::Visible);
                false
            }
            ButtonPressedTarget::ConfirmKillCancel => {
                self.resolve_confirm_kill_running(ConfirmAnswer::Cancel)
            }
            ButtonPressedTarget::ConfirmKillConfirm => {
                self.resolve_confirm_kill_running(ConfirmAnswer::Confirm)
            }
            ButtonPressedTarget::StopProgramsKeep => {
                self.resolve_stop_programs(ConfirmAnswer::Cancel)
            }
            ButtonPressedTarget::StopProgramsStop => {
                self.resolve_stop_programs(ConfirmAnswer::Confirm)
            }
            ButtonPressedTarget::ConfirmDeleteCancel => {
                self.resolve_confirm_delete_agent(ConfirmAnswer::Cancel)
            }
            ButtonPressedTarget::ConfirmDeleteConfirm => {
                self.resolve_confirm_delete_agent(ConfirmAnswer::Confirm)
            }
            ButtonPressedTarget::ConfirmDeleteWorktreeCancel => {
                self.resolve_confirm_delete_worktree(ConfirmAnswer::Cancel)
            }
            ButtonPressedTarget::ConfirmDeleteWorktreeConfirm => {
                self.resolve_confirm_delete_worktree(ConfirmAnswer::Confirm)
            }
            ButtonPressedTarget::ConfirmDeleteLeftoverFolderCancel => {
                self.resolve_confirm_delete_leftover_folder(ConfirmAnswer::Cancel)
            }
            ButtonPressedTarget::ConfirmDeleteLeftoverFolderConfirm => {
                self.resolve_confirm_delete_leftover_folder(ConfirmAnswer::Confirm)
            }
            ButtonPressedTarget::ConfirmDeleteTerminalCancel => {
                self.resolve_confirm_delete_terminal(ConfirmAnswer::Cancel)
            }
            ButtonPressedTarget::ConfirmDeleteTerminalConfirm => {
                self.resolve_confirm_delete_terminal(ConfirmAnswer::Confirm)
            }
            ButtonPressedTarget::ConfirmCloseTabCancel => {
                self.resolve_confirm_close_tab(ConfirmAnswer::Cancel)
            }
            ButtonPressedTarget::ConfirmCloseTabConfirm => {
                self.resolve_confirm_close_tab(ConfirmAnswer::Confirm)
            }
            ButtonPressedTarget::ConfirmStopTabCancel => {
                self.resolve_confirm_stop_tab(ConfirmAnswer::Cancel)
            }
            ButtonPressedTarget::ConfirmStopTabConfirm => {
                self.resolve_confirm_stop_tab(ConfirmAnswer::Confirm)
            }
            ButtonPressedTarget::ConfirmDetachAgentCancel => {
                self.resolve_confirm_detach_agent(ConfirmAnswer::Cancel)
            }
            ButtonPressedTarget::ConfirmDetachAgentConfirm => {
                self.resolve_confirm_detach_agent(ConfirmAnswer::Confirm)
            }
            ButtonPressedTarget::ConfirmRecreateWorkingCopyCancel => {
                self.resolve_confirm_recreate_working_copy(ConfirmAnswer::Cancel)
            }
            ButtonPressedTarget::ConfirmRecreateWorkingCopyConfirm => {
                self.resolve_confirm_recreate_working_copy(ConfirmAnswer::Confirm)
            }
            ButtonPressedTarget::ConfirmChangeBaseBranchCancel => {
                self.resolve_confirm_change_base_branch(ConfirmAnswer::Cancel)
            }
            ButtonPressedTarget::ConfirmChangeBaseBranchConfirm => {
                self.resolve_confirm_change_base_branch(ConfirmAnswer::Confirm)
            }
            ButtonPressedTarget::ProjectInfoClose => {
                self.close_project_info();
                false
            }
            ButtonPressedTarget::ConfirmCheckoutDefaultBranchCancel => {
                self.resolve_confirm_checkout_default_branch(ConfirmAnswer::Cancel)
            }
            ButtonPressedTarget::ConfirmCheckoutDefaultBranchConfirm => {
                self.resolve_confirm_checkout_default_branch(ConfirmAnswer::Confirm)
            }
            ButtonPressedTarget::ConfirmDeleteProjectCancel => {
                self.resolve_confirm_delete_project(ConfirmAnswer::Cancel)
            }
            ButtonPressedTarget::ConfirmDeleteProjectConfirm => {
                self.resolve_confirm_delete_project(ConfirmAnswer::Confirm)
            }
            ButtonPressedTarget::ConfirmRemoveProjectCancel => {
                self.resolve_confirm_remove_project(ConfirmAnswer::Cancel)
            }
            ButtonPressedTarget::ConfirmRemoveProjectConfirm => {
                self.resolve_confirm_remove_project(ConfirmAnswer::Confirm)
            }
            ButtonPressedTarget::ConfirmDeleteMacroCancel => {
                self.resolve_confirm_delete_macro(ConfirmAnswer::Cancel)
            }
            ButtonPressedTarget::ConfirmDeleteMacroConfirm => {
                self.resolve_confirm_delete_macro(ConfirmAnswer::Confirm)
            }
            // Focus follows the click first, so the button that renders as armed
            // is the one that acts.
            ButtonPressedTarget::EditMacroCancel => {
                self.focus_macro_edit_control(MacroEditFocus::Cancel);
                self.cancel_macro_edit();
                false
            }
            ButtonPressedTarget::EditMacroSave => {
                self.focus_macro_edit_control(MacroEditFocus::Save);
                self.save_macro_edit();
                false
            }
            ButtonPressedTarget::ConfigureFieldCancel => {
                self.focus_configure_control(ConfigureFieldFocus::Cancel);
                self.cancel_configure_modal();
                false
            }
            ButtonPressedTarget::ConfigureFieldSave => {
                self.focus_configure_control(ConfigureFieldFocus::Save);
                if let Err(err) = self.apply_configure_modal() {
                    self.set_error(format!("{err:#}"));
                }
                false
            }
            ButtonPressedTarget::ConfirmQuitCancel => {
                self.resolve_confirm_quit(ConfirmAnswer::Cancel)
            }
            ButtonPressedTarget::ConfirmQuitConfirm => {
                self.resolve_confirm_quit(ConfirmAnswer::Confirm)
            }
            ButtonPressedTarget::ConfirmDiscardCancel => {
                self.resolve_confirm_discard_file(ConfirmAnswer::Cancel)
            }
            ButtonPressedTarget::ConfirmDiscardConfirm => {
                self.resolve_confirm_discard_file(ConfirmAnswer::Confirm)
            }
            ButtonPressedTarget::ConfirmCreateInitialCommitCancel => {
                self.resolve_confirm_create_initial_commit(ConfirmAnswer::Cancel)
            }
            ButtonPressedTarget::ConfirmCreateInitialCommitConfirm => {
                self.resolve_confirm_create_initial_commit(ConfirmAnswer::Confirm)
            }
            ButtonPressedTarget::ConfirmInitRepoCancel => {
                self.resolve_confirm_init_repo(ConfirmAnswer::Cancel)
            }
            ButtonPressedTarget::ConfirmInitRepoConfirm => {
                self.resolve_confirm_init_repo(ConfirmAnswer::Confirm)
            }
            ButtonPressedTarget::ConfirmNonDefaultBranchCancel
            | ButtonPressedTarget::AgentInfoClose => {
                self.prompt = PromptState::None;
                false
            }
            ButtonPressedTarget::ConfirmNonDefaultBranchAdd => {
                if let PromptState::ConfirmNonDefaultBranch { focus, .. } = &mut self.prompt {
                    *focus = ConfirmNonDefaultBranchFocus::Add;
                }
                self.resolve_confirm_non_default_branch()
            }
            ButtonPressedTarget::ConfirmUseExistingBranchCancel => {
                self.resolve_confirm_use_existing_branch(ConfirmAnswer::Cancel)
            }
            ButtonPressedTarget::ConfirmUseExistingBranchUse => {
                self.resolve_confirm_use_existing_branch(ConfirmAnswer::Confirm)
            }
            ButtonPressedTarget::ConfigReloadFailedClose => {
                self.resolve_config_reload_failed(ConfirmAnswer::Cancel)
            }
            ButtonPressedTarget::ConfigReloadFailedApply => {
                self.resolve_config_reload_failed(ConfirmAnswer::Confirm)
            }
            ButtonPressedTarget::AddProjectFailedOk => self.resolve_add_project_failed(),
            // The clicked button takes focus first, so a click and the focused
            // confirm key are the same act reaching the same place.
            ButtonPressedTarget::StartupCommandLogsClose => {
                if let PromptState::StartupCommandLogs(prompt) = &mut self.prompt {
                    prompt.focus = StartupCommandLogFocus::Close;
                }
                self.close_startup_command_logs();
                false
            }
            // The clicked pill takes focus first, so the shared activation path
            // (which reads the focused button) does exactly what the click meant.
            ButtonPressedTarget::FirstLoadPrimary => {
                if let PromptState::FirstLoad(prompt) = &mut self.prompt {
                    prompt.focus = FirstLoadButton::Primary;
                }
                self.activate_first_load_button()
            }
            ButtonPressedTarget::FirstLoadSecondary => {
                if let PromptState::FirstLoad(prompt) = &mut self.prompt {
                    prompt.focus = FirstLoadButton::Secondary;
                }
                self.activate_first_load_button()
            }
            ButtonPressedTarget::FirstLoadLink => self.activate_first_load_link(),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::app::test_support::*;
    use crate::app::{
        ChangeAgentProviderMode, ConfirmFocus, FocusPane, OverlayMouseLayout, TextInput,
    };
    use crossterm::event::{KeyCode, KeyModifiers};
    use ratatui::layout::Rect;

    #[test]
    fn retarget_prompt_still_opens_in_retarget_mode() {
        // Opening the ctrl+p retarget prompt (as opposed to the new-agent-tab
        // picker) must use ChangeAgentProviderMode::Retarget.
        let mut app = test_app(default_bindings());
        app.open_change_agent_provider_prompt();
        match &app.prompt {
            PromptState::ChangeAgentProvider(prompt) => {
                assert_eq!(prompt.mode, ChangeAgentProviderMode::Retarget);
            }
            other => panic!("expected change-agent-provider prompt, got {other:?}"),
        }
    }

    // ── Pickers confirm by picking, not by a button ─────────────────────────

    /// Every click inside a provider picker must resolve to a row or to
    /// nothing. Walking every cell of the modal's frame, rather than the rects
    /// of former buttons, fails the test when a button is added anywhere.
    #[test]
    fn nothing_inside_a_provider_picker_is_a_button() {
        use super::super::modal::layout_publishes_confirm_button;

        let mut app = test_app(default_bindings());
        let project = app.engine.projects[0].clone();
        let cases: Vec<(&str, PromptState)> = vec![
            (
                "ChangeAgentProvider",
                PromptState::ChangeAgentProvider(agent_provider_prompt()),
            ),
            (
                "ChangeDefaultProvider",
                PromptState::ChangeDefaultProvider(default_provider_prompt()),
            ),
            (
                "ChangeProjectDefaultProvider",
                PromptState::ChangeProjectDefaultProvider(project_default_provider_prompt(
                    project.id.clone(),
                    project.name.clone(),
                )),
            ),
        ];
        for (name, prompt) in cases {
            app.prompt = prompt;
            render_once(&mut app);
            assert!(
                !layout_publishes_confirm_button(&app.overlay_layout.active),
                "{name}: a picker confirms by picking and must publish no commit button"
            );
            let frame = app
                .overlay_layout
                .frame
                .get()
                .expect("the modal must claim a frame rect");
            for row in frame.y..frame.y + frame.height {
                for column in frame.x..frame.x + frame.width {
                    if let Some(target) = app.prompt_mouse_target(column, row) {
                        assert!(
                            ButtonPressedTarget::from_prompt_target(target).is_none(),
                            "{name}: ({column},{row}) hit-tests to the button target {target:?}"
                        );
                    }
                }
            }
        }
    }
    #[test]
    fn prompt_family_keyboard_routes_preserve_each_modal_domain() {
        let mut app = test_app(default_bindings());
        app.prompt = PromptState::ConfirmQuit {
            agent_count: 1,
            terminal_count: 0,
            attached: Vec::new(),
            focus: ConfirmFocus::Cancel,
        };
        tap(&mut app, KeyCode::Tab);
        assert!(matches!(
            app.prompt,
            PromptState::ConfirmQuit {
                focus: ConfirmFocus::Confirm,
                ..
            }
        ));

        let mut app = browse_projects_app();
        if let PromptState::BrowseProjects {
            editing_path,
            path_input,
            tab_completions,
            tab_index,
            ..
        } = &mut app.prompt
        {
            *editing_path = true;
            path_input.set_text("/tmp/demo".to_string());
            tab_completions.push("/tmp/demo-one".to_string());
            *tab_index = 1;
        }
        tap(&mut app, KeyCode::Esc);
        let PromptState::BrowseProjects {
            editing_path,
            path_input,
            tab_completions,
            tab_index,
            ..
        } = &app.prompt
        else {
            panic!("expected project browser");
        };
        assert!(!editing_path);
        assert!(path_input.is_empty());
        assert_eq!(tab_completions, &Vec::<String>::new());
        assert_eq!(*tab_index, 0);

        let mut app = test_app(default_bindings());
        let mut prompt = startup_command_logs_prompt();
        prompt.focus = StartupCommandLogFocus::Close;
        app.prompt = PromptState::StartupCommandLogs(prompt);
        tap(&mut app, KeyCode::Char(' '));
        assert!(matches!(app.prompt, PromptState::None));
        assert!(app.startup_log_selection.is_none());
    }

    #[test]
    fn agent_info_prompt_mouse_close_dismisses() {
        use ratatui::Terminal;
        use ratatui::backend::TestBackend;

        let mut app = test_app(default_bindings());
        app.open_agent_info();

        // Render once so the overlay layout (the Close button rect) is populated.
        let backend = TestBackend::new(100, 30);
        let mut terminal = Terminal::new(backend).expect("terminal");
        terminal
            .draw(|frame| app.render(frame))
            .expect("render frame");

        let OverlayMouseLayout::AgentInfo { close_button } = app.overlay_layout.active else {
            panic!("expected AgentInfo overlay layout after render");
        };
        let cx = close_button.x + close_button.width / 2;
        let cy = close_button.y + close_button.height / 2;

        // A full click (Down then Up) on the Close button dismisses the modal.
        app.handle_mouse(mouse(MouseEventKind::Down(MouseButton::Left), cx, cy));
        app.handle_mouse(mouse(MouseEventKind::Up(MouseButton::Left), cx, cy));

        assert!(matches!(app.prompt, PromptState::None));
    }

    // Mouse-down on a modal button arms the press but does not fire the
    // action: the activation lives on mouse-up so that dragging off the
    // button cancels the click (universal GUI convention).
    #[test]
    fn prompt_mouse_down_on_button_arms_pressed_state_without_firing() {
        let mut app = test_app(default_bindings());
        app.prompt = PromptState::ConfirmKillRunning(confirm_kill_running_prompt());
        install_confirm_kill_running_overlay(&mut app);

        // Click inside the Kill button (cols 52..68, row 10..13).
        app.handle_mouse(mouse(MouseEventKind::Down(MouseButton::Left), 55, 11));

        assert!(matches!(app.prompt, PromptState::ConfirmKillRunning(_)));
        assert_eq!(
            app.pressed_button,
            Some(PressedButton {
                target: ButtonPressedTarget::ConfirmKillConfirm,
                inside: true,
            })
        );
    }

    #[test]
    fn prompt_mouse_up_inside_pressed_button_fires_action() {
        let mut app = test_app(default_bindings());
        app.prompt = PromptState::ConfirmKillRunning(confirm_kill_running_prompt());
        install_confirm_kill_running_overlay(&mut app);

        // Click Cancel: deterministically returns to the prior
        // KillRunning prompt regardless of running-process state.
        app.handle_mouse(mouse(MouseEventKind::Down(MouseButton::Left), 35, 11));
        app.handle_mouse(mouse(MouseEventKind::Up(MouseButton::Left), 35, 11));

        assert!(matches!(app.prompt, PromptState::KillRunning(_)));
        assert_eq!(app.pressed_button, None);
    }

    #[test]
    fn prompt_mouse_drag_outside_clears_inside_flag() {
        let mut app = test_app(default_bindings());
        app.prompt = PromptState::ConfirmKillRunning(confirm_kill_running_prompt());
        install_confirm_kill_running_overlay(&mut app);

        app.handle_mouse(mouse(MouseEventKind::Down(MouseButton::Left), 55, 11));
        // Drag far outside the modal: coordinate (0, 0) is well outside
        // either button rect.
        app.handle_mouse(mouse(MouseEventKind::Drag(MouseButton::Left), 0, 0));

        assert_eq!(
            app.pressed_button,
            Some(PressedButton {
                target: ButtonPressedTarget::ConfirmKillConfirm,
                inside: false,
            })
        );
    }

    #[test]
    fn prompt_mouse_up_outside_pressed_button_does_not_fire() {
        let mut app = test_app(default_bindings());
        app.prompt = PromptState::ConfirmKillRunning(confirm_kill_running_prompt());
        install_confirm_kill_running_overlay(&mut app);

        app.handle_mouse(mouse(MouseEventKind::Down(MouseButton::Left), 55, 11));
        app.handle_mouse(mouse(MouseEventKind::Drag(MouseButton::Left), 0, 0));
        app.handle_mouse(mouse(MouseEventKind::Up(MouseButton::Left), 0, 0));

        assert!(matches!(app.prompt, PromptState::ConfirmKillRunning(_)));
        assert_eq!(app.pressed_button, None);
    }

    #[test]
    fn prompt_mouse_drag_back_inside_re_arms_action() {
        let mut app = test_app(default_bindings());
        app.prompt = PromptState::ConfirmKillRunning(confirm_kill_running_prompt());
        install_confirm_kill_running_overlay(&mut app);

        // Press Cancel, drag out, drag back in, release: the press
        // re-arms when the cursor returns to the original button so the
        // action fires on Up.
        app.handle_mouse(mouse(MouseEventKind::Down(MouseButton::Left), 35, 11));
        app.handle_mouse(mouse(MouseEventKind::Drag(MouseButton::Left), 0, 0));
        app.handle_mouse(mouse(MouseEventKind::Drag(MouseButton::Left), 35, 11));
        app.handle_mouse(mouse(MouseEventKind::Up(MouseButton::Left), 35, 11));

        assert!(matches!(app.prompt, PromptState::KillRunning(_)));
        assert_eq!(app.pressed_button, None);
    }

    #[test]
    fn prompt_mouse_up_on_sibling_button_does_not_fire() {
        let mut app = test_app(default_bindings());
        app.prompt = PromptState::ConfirmKillRunning(confirm_kill_running_prompt());
        install_confirm_kill_running_overlay(&mut app);

        // Press Kill, release on Cancel: neither fires.
        app.handle_mouse(mouse(MouseEventKind::Down(MouseButton::Left), 55, 11));
        app.handle_mouse(mouse(MouseEventKind::Up(MouseButton::Left), 35, 11));

        assert!(matches!(app.prompt, PromptState::ConfirmKillRunning(_)));
        assert_eq!(app.pressed_button, None);
    }

    #[test]
    fn prompt_keystroke_clears_pressed_state() {
        let mut app = test_app(default_bindings());
        app.prompt = PromptState::ConfirmKillRunning(confirm_kill_running_prompt());
        install_confirm_kill_running_overlay(&mut app);

        app.handle_mouse(mouse(MouseEventKind::Down(MouseButton::Left), 55, 11));
        assert!(app.pressed_button.is_some());

        // Any key event during a held press cancels the press so the
        // visual highlight does not outlive its trigger.
        app.handle_key(KeyEvent::new(KeyCode::Esc, KeyModifiers::NONE))
            .unwrap();

        assert_eq!(app.pressed_button, None);
    }

    #[test]
    fn prompt_modal_close_clears_pressed_state_via_watchdog() {
        let mut app = test_app(default_bindings());
        app.prompt = PromptState::ConfirmKillRunning(confirm_kill_running_prompt());
        install_confirm_kill_running_overlay(&mut app);

        app.handle_mouse(mouse(MouseEventKind::Down(MouseButton::Left), 55, 11));
        assert!(app.pressed_button.is_some());

        // Modal closes via some other path (e.g. a non-prompt action). The
        // next mouse event should drop the stale press without firing
        // anything.
        app.prompt = PromptState::None;
        app.overlay_layout.active = OverlayMouseLayout::None;
        app.handle_mouse(mouse(MouseEventKind::Up(MouseButton::Left), 55, 11));

        assert_eq!(app.pressed_button, None);
    }

    fn install_confirm_kill_running_overlay(app: &mut App) {
        app.overlay_layout.active = OverlayMouseLayout::ConfirmKillRunning {
            cancel_button: Rect::new(34, 10, 16, 3),
            kill_button: Rect::new(52, 10, 16, 3),
        };
    }

    #[test]
    fn mouse_click_while_prompt_open_does_not_change_underlying_focus() {
        let mut app = test_app(default_bindings());
        app.focus = FocusPane::Left;
        app.prompt = PromptState::Command {
            input: TextInput::with_text("help".to_string()),
            selected: 0,
        };
        install_command_overlay(&mut app, 1);

        app.handle_mouse(mouse(MouseEventKind::Down(MouseButton::Left), 0, 0));

        assert_eq!(app.focus, FocusPane::Left);
        assert!(matches!(app.prompt, PromptState::Command { .. }));
    }
}
