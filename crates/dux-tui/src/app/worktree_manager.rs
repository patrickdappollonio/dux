//! The TUI worktree manager: the manual override for removing a worktree, and
//! the branch with it.
//!
//! Which worktrees the manager owns, which are removable and what a removal
//! does to the branch live in [`dux_core::worktree_manager`], shared with the
//! web route; this module opens the picker and the confirmation and dispatches
//! the removal onto a background worker. It lists left-over folders too, each
//! with its own action list.

use super::{
    App, ConfirmAnswer, ConfirmDeleteLeftoverFolderPrompt, ConfirmDeleteWorktreePrompt,
    CreateAgentRequest, DeleteWorktreeFocus, FullscreenOverlay, InputTarget, LeftoverFolderAction,
    LeftoverFolderActionsPrompt, Listing, ManageWorktreeVisualRow, ManageWorktreesPrompt,
    ManagerSelection, MouseClickTarget, OwnWorktreeAction, OwnWorktreeActionsPrompt,
    ProjectActionsPrompt, ProjectWorktreeEntry, ProjectWorktreeVisualRow, PromptState,
    WorktreesFinalOutcome, manage_worktree_visual_rows, manager_selectable_rows,
    project_worktree_visual_rows, selectable_project_worktree_indices,
};
use crate::keybindings::{Action, BindingScope};
use crate::model::Project;
use crate::statusline::StatusTone;
use crossterm::event::KeyEvent;

impl App {
    /// Per-project body for `ManageWorktrees`: opens the manager and spawns the
    /// listing worker.
    pub(crate) fn begin_manage_worktrees_for_project(
        &mut self,
        project: Project,
        return_to: Option<Box<ProjectActionsPrompt>>,
    ) {
        if project.path_missing {
            self.prompt = PromptState::None;
            self.set_status_text(
                StatusTone::Warning,
                dux_core::status_text!["Project path not found: ", n(&project.path)],
            );
            return;
        }

        self.input_target = InputTarget::None;
        self.fullscreen_overlay = FullscreenOverlay::None;
        self.prompt = PromptState::ManageWorktrees(ManageWorktreesPrompt {
            return_to,
            project: project.clone(),
            entries: Vec::new(),
            others: Vec::new(),
            leftovers: Vec::new(),
            loading: true,
            selected: None,
            error: None,
        });
        // Declare the loading→final states together, as the adopt picker does:
        // the final depends on whether the manager is still open and matching.
        let project_name = project.name.clone();
        let op = dux_core::engine::status_op("Listing the selected project's worktrees...")
            .resolve_in_handler(move |o: &WorktreesFinalOutcome| match o {
                WorktreesFinalOutcome::Loaded => dux_core::engine::Final::info(
                    "Choose a worktree to remove, or one of your own to start an agent in. \
                 Worktrees an agent holds are listed but cannot be removed here; delete that \
                 agent first. Deleting a standalone agent leaves its directory in place, so \
                 remove that one yourself.",
                ),
                WorktreesFinalOutcome::Failed(error) => {
                    dux_core::engine::Final::error(dux_core::status_text![
                        "Failed to list worktrees for project ",
                        q(&project_name),
                        format!(": {error}")
                    ])
                }
                WorktreesFinalOutcome::Dismissed => dux_core::engine::Final::clear(),
            });
        let pending = self.engine.begin_status_op(&op);
        let op_id = op.id().to_string();
        self.pending_worktree_ops.insert(op_id.clone(), op);
        self.engine
            .spawn_manageable_worktrees_worker(project, Some(op_id));
        self.apply_reaction(dux_core::engine::EventReaction::Status(pending));
    }

    /// Act on the manager's selected row: a worktree raises its removal
    /// confirmation, one of the person's own and a left-over folder open
    /// their actions.
    pub(crate) fn activate_manager_selection(&mut self) {
        let PromptState::ManageWorktrees(prompt) = &self.prompt else {
            return;
        };
        match prompt.selected {
            Some(ManagerSelection::Leftover(index)) => self.open_leftover_folder_actions(index),
            Some(ManagerSelection::Own(index)) => self.open_own_worktree_actions(index),
            Some(ManagerSelection::Worktree(_)) | None => self.confirm_delete_selected_worktree(),
        }
    }

    /// Open the actions of the manager's `index`th other worktree, one of the
    /// person's own an agent can start in.
    fn open_own_worktree_actions(&mut self, index: usize) {
        let PromptState::ManageWorktrees(prompt) = &self.prompt else {
            return;
        };
        let Some(worktree) = prompt
            .others
            .get(index)
            .filter(|entry| entry.is_external() && entry.is_selectable())
            .cloned()
        else {
            self.set_error("No worktree of yours is selected.");
            return;
        };
        self.prompt = PromptState::OwnWorktreeActions(Box::new(OwnWorktreeActionsPrompt::new(
            prompt.clone(),
            worktree,
        )));
    }

    /// Close one of the person's worktrees' actions, back onto the manager.
    pub(super) fn close_own_worktree_actions(&mut self) {
        let PromptState::OwnWorktreeActions(prompt) = &self.prompt else {
            return;
        };
        self.prompt = PromptState::ManageWorktrees(prompt.previous.clone());
    }

    /// Run the action under the cursor of one of the person's worktrees.
    fn activate_own_worktree_action(&mut self) {
        let PromptState::OwnWorktreeActions(prompt) = &self.prompt else {
            return;
        };
        let prompt = (**prompt).clone();
        match prompt.actions.get(prompt.selected).copied() {
            Some(OwnWorktreeAction::StartAgent) => {
                let request =
                    external_worktree_request(prompt.previous.project.clone(), &prompt.worktree);
                self.open_name_new_agent_prompt_for_request(request);
            }
            Some(OwnWorktreeAction::CopyPath) => {
                self.prompt = PromptState::ManageWorktrees(prompt.previous.clone());
                self.copy_to_clipboard(
                    &prompt.worktree.path.to_string_lossy(),
                    "Worktree's path copied to clipboard.",
                );
            }
            None => {}
        }
    }

    pub(super) fn handle_own_worktree_actions_prompt_key(&mut self, key: KeyEvent) -> Option<bool> {
        let PromptState::OwnWorktreeActions(prompt) = &mut self.prompt else {
            return None;
        };
        let rows = prompt.actions.len();
        match self.bindings.lookup(&key, BindingScope::Palette) {
            Some(Action::CloseOverlay) => self.close_own_worktree_actions(),
            Some(Action::MoveDown) if prompt.selected + 1 < rows => prompt.selected += 1,
            Some(Action::MoveUp) if prompt.selected > 0 => prompt.selected -= 1,
            Some(Action::Confirm) => self.activate_own_worktree_action(),
            _ => {}
        }
        Some(false)
    }

    /// A click on one of the person's worktrees' action rows selects it; a
    /// double click runs it, like every other picker.
    pub(super) fn click_own_worktree_action_item(&mut self, index: usize) {
        let double_click = self.register_mouse_click(MouseClickTarget::CommandPalette, Some(index));
        let PromptState::OwnWorktreeActions(prompt) = &mut self.prompt else {
            return;
        };
        if index >= prompt.actions.len() {
            return;
        }
        prompt.selected = index;
        if double_click {
            self.activate_own_worktree_action();
        }
    }

    /// Open the manager's `index`th left-over folder's actions.
    fn open_leftover_folder_actions(&mut self, index: usize) {
        let PromptState::ManageWorktrees(prompt) = &self.prompt else {
            return;
        };
        let Some(folder) = prompt.leftovers.get(index).cloned() else {
            self.set_error("No left-over folder is selected.");
            return;
        };
        self.prompt = PromptState::LeftoverFolderActions(Box::new(
            LeftoverFolderActionsPrompt::new(prompt.clone(), folder),
        ));
    }

    /// A fresh listing landing while a left-over folder's actions or delete
    /// confirmation is open: unchanged rows stay open, changed ones close, saying why.
    pub(super) fn refresh_open_leftover_prompt(
        &mut self,
        project_id: &str,
        entries: Vec<dux_core::worktree_manager::ManagedWorktree>,
        others: Vec<ProjectWorktreeEntry>,
        leftovers: Vec<dux_core::leftover_folders::LeftoverFolder>,
    ) -> Option<dux_core::status_text::StatusText> {
        let (manager, folder) = match &mut self.prompt {
            PromptState::LeftoverFolderActions(prompt) => (&mut prompt.previous, &prompt.folder),
            PromptState::ConfirmDeleteLeftoverFolder(prompt) => {
                (&mut prompt.previous.previous, &prompt.previous.folder)
            }
            _ => return None,
        };
        if manager.project.id != project_id {
            return None;
        }
        let fresh = leftovers.iter().position(|row| row.path == folder.path);
        let unchanged = fresh.is_some_and(|index| leftovers[index] == *folder);
        let note = match fresh {
            _ if unchanged => None,
            Some(_) => Some(dux_core::status_text![
                "The row for the left-over folder at ",
                n(folder.path.display()),
                " changed while it was open, so it was closed before anything was deleted. Look \
                 again at the refreshed worktree manager before deleting it."
            ]),
            None => Some(dux_core::status_text![
                "The left-over folder at ",
                n(folder.path.display()),
                " is no longer listed, so nothing was deleted. Look again at the refreshed \
                 worktree manager."
            ]),
        };
        manager.selected = fresh.map(ManagerSelection::Leftover).or_else(|| {
            crate::app::manager_selectable_rows(&entries, &others, &leftovers)
                .into_iter()
                .next()
        });
        manager.entries = entries;
        manager.others = others;
        manager.leftovers = leftovers;
        manager.loading = false;
        manager.error = None;
        if note.is_some() {
            let manager = manager.clone();
            self.prompt = PromptState::ManageWorktrees(manager);
        }
        note
    }

    /// Close a left-over folder's actions, back onto the manager.
    pub(super) fn close_leftover_folder_actions(&mut self) {
        let PromptState::LeftoverFolderActions(prompt) = &self.prompt else {
            return;
        };
        self.prompt = PromptState::ManageWorktrees(prompt.previous.clone());
    }

    /// Run the action under the left-over folder list's cursor.
    pub(super) fn activate_leftover_folder_action(&mut self) {
        let PromptState::LeftoverFolderActions(prompt) = &self.prompt else {
            return;
        };
        let prompt = (**prompt).clone();
        match prompt.actions.get(prompt.selected).copied() {
            Some(LeftoverFolderAction::CopyPath) => {
                self.prompt = PromptState::ManageWorktrees(prompt.previous.clone());
                self.copy_to_clipboard(
                    &prompt.folder.path.to_string_lossy(),
                    "Folder's path copied to clipboard.",
                );
            }
            Some(LeftoverFolderAction::DeleteFolder) => {
                let delete_branches =
                    !prompt.folder.folder_present || prompt.folder.deletes_branches_by_default();
                self.prompt = PromptState::ConfirmDeleteLeftoverFolder(Box::new(
                    ConfirmDeleteLeftoverFolderPrompt {
                        previous: prompt,
                        delete_branches,
                        focus: DeleteWorktreeFocus::Cancel,
                    },
                ));
            }
            None => {}
        }
    }

    /// Resolve the left-over folder delete's confirmation: cancelling returns to the
    /// folder's actions, and confirming closes everything and dispatches the delete.
    pub(super) fn resolve_confirm_delete_leftover_folder(&mut self, answer: ConfirmAnswer) -> bool {
        let PromptState::ConfirmDeleteLeftoverFolder(prompt) = &self.prompt else {
            return false;
        };
        let prompt = (**prompt).clone();
        if answer == ConfirmAnswer::Cancel {
            self.prompt = PromptState::LeftoverFolderActions(Box::new(prompt.previous));
            self.set_info("Delete cancelled. The left-over folder and its branches are unchanged.");
            return false;
        }
        self.prompt = PromptState::None;
        self.dispatch_leftover_folder_removal(&prompt);
        self.return_to_project_actions(prompt.previous.previous.return_to.clone());
        false
    }

    /// Delete the folder on a background worker, with a keyed Busy and the
    /// shared report of what happened as the final.
    fn dispatch_leftover_folder_removal(&mut self, prompt: &ConfirmDeleteLeftoverFolderPrompt) {
        let folder = prompt.folder();
        let path = folder.path.clone();
        let display_path = dux_core::home_path::shorten_home(&path);
        let delete_branches = if prompt.delete_branches {
            folder.branches.clone()
        } else {
            Vec::new()
        };
        let admission = self.engine.admit_leftover_removal(
            &prompt.previous.previous.project.id,
            &path,
            delete_branches,
        );
        let report_path = display_path.clone();
        let outcome_final = move |outcome: &dux_core::leftover_folders::LeftoverRemovalOutcome| {
            leftover_removal_final(&report_path, outcome)
        };
        let ticket = match admission {
            None => {
                self.set_error(dux_core::status_text![
                    "Nothing was deleted: the project that owned ",
                    n(display_path),
                    " is no longer in dux. Add the project again to manage its left-over folders."
                ]);
                return;
            }
            Some(dux_core::leftover_folders::LeftoverAdmission::Refused(outcome)) => {
                let resolved = dux_core::engine::ResolvedFinal::new(
                    "leftover-folder-removal-refused",
                    outcome_final(&outcome),
                );
                self.apply_reaction(resolved.into_reaction());
                return;
            }
            Some(dux_core::leftover_folders::LeftoverAdmission::Admitted(ticket)) => ticket,
        };
        let op = dux_core::engine::status_op(dux_core::status_text![
            "Deleting the left-over folder at ",
            n(display_path),
            "..."
        ])
        .on_success(outcome_final)
        .on_failure(move |error: &String| {
            dux_core::engine::Final::error(dux_core::status_text![
                "Could not delete the left-over folder at ",
                n(display_path),
                ": ",
                error.as_str()
            ])
        });
        let ticket = ticket.ending_under(op.key());
        let reaction = self.engine.spawn_status_op(op, move || ticket.run());
        self.apply_reaction(reaction);
    }

    /// Open the removal confirmation for the manager's selected row. A row an
    /// agent holds is refused as the web route's 409 does; it stays listed.
    pub(crate) fn confirm_delete_selected_worktree(&mut self) {
        let PromptState::ManageWorktrees(prompt) = &self.prompt else {
            return;
        };
        let Some(entry) = (match prompt.selected {
            Some(ManagerSelection::Worktree(index)) => prompt.entries.get(index),
            Some(ManagerSelection::Own(_) | ManagerSelection::Leftover(_)) | None => None,
        }) else {
            self.set_error("No worktree is selected.");
            return;
        };
        if !entry.is_removable() {
            let short = dux_core::home_path::shorten_home(&entry.path);
            self.set_error(attached_prose(&short));
            return;
        }
        let confirm = ConfirmDeleteWorktreePrompt {
            previous: prompt.clone(),
            project: prompt.project.clone(),
            path: entry.path.clone(),
            label: entry.label.clone(),
            branch: entry.branch.clone(),
            maker: entry.maker,
            dirty: entry.dirty.clone(),
            // Default ON, matching the web dialog's checkbox: this surface
            // exists to delete a branch by hand, so the common case is default.
            // A worktree dux cannot tell it made has no box: its branch stays.
            delete_branch: entry.offers_branch_delete(),
            focus: DeleteWorktreeFocus::Cancel,
        };
        self.prompt = PromptState::ConfirmDeleteWorktree(Box::new(confirm));
    }

    /// Resolve the removal confirmation: cancelling returns to the manager, and
    /// confirming closes everything and dispatches, since a relist buries the report.
    pub(super) fn resolve_confirm_delete_worktree(&mut self, answer: ConfirmAnswer) -> bool {
        let PromptState::ConfirmDeleteWorktree(prompt) = &self.prompt else {
            return false;
        };
        let prompt = prompt.clone();
        if answer == ConfirmAnswer::Cancel {
            self.prompt = PromptState::ManageWorktrees(prompt.previous);
            self.set_info("Removal cancelled. The worktree and its branch are unchanged.");
            return false;
        }
        self.prompt = PromptState::None;
        self.dispatch_worktree_removal(&prompt);
        // A manager opened from a project's action list closes back onto it.
        self.return_to_project_actions(prompt.previous.return_to.clone());
        false
    }

    /// Run the removal on a background worker, with a keyed Busy and a final that
    /// says what actually happened to the branch; `git branch -D` can refuse.
    fn dispatch_worktree_removal(&mut self, prompt: &ConfirmDeleteWorktreePrompt) {
        let path = prompt.path.clone();
        let display_path = dux_core::home_path::shorten_home(&path);
        let failure_path = display_path.clone();
        // Decided by the engine against LIVE state at this moment (the agents now,
        // an agent being created, a removal under way), never the listing on screen.
        let admission =
            self.engine
                .admit_manager_removal(&prompt.project.id, &path, prompt.asked());
        let outcome_final = move |outcome: &dux_core::worktree_manager::RemovalOutcome| {
            worktree_removal_final(&display_path, outcome)
        };
        let ticket = match admission {
            None => {
                self.set_error(dux_core::status_text![
                    "Nothing was removed: the project that owned ",
                    n(failure_path),
                    " is no longer in dux. Add the project again to manage its worktrees."
                ]);
                return;
            }
            Some(dux_core::worktree_manager::RemovalAdmission::Refused(outcome)) => {
                let resolved = dux_core::engine::ResolvedFinal::new(
                    "worktree-removal-refused",
                    outcome_final(&outcome),
                );
                self.apply_reaction(resolved.into_reaction());
                return;
            }
            Some(dux_core::worktree_manager::RemovalAdmission::Admitted(ticket)) => ticket,
        };
        let busy = if let Some(waiting) = ticket.waiting_for() {
            dux_core::status_text![
                "Removing the worktree at ",
                n(failure_path),
                format!(": waiting for {waiting} in it to finish first...")
            ]
        } else {
            dux_core::status_text!["Removing the worktree at ", n(failure_path), "..."]
        };
        let op = dux_core::engine::status_op(busy)
            .on_success(outcome_final)
            .on_failure(move |error: &dux_core::worktree_manager::RemovalError| {
                worktree_removal_error_final(&failure_path, error)
            });
        let ticket = ticket.ending_under(op.key());
        let reaction = self.engine.spawn_status_op(op, move || ticket.run());
        self.apply_reaction(reaction);
    }

    /// Close the worktree manager, back onto the action list it was opened
    /// from.
    pub(super) fn close_worktree_manager(&mut self) {
        let return_to = match &mut self.prompt {
            PromptState::ManageWorktrees(prompt) => prompt.return_to.take(),
            _ => None,
        };
        self.prompt = PromptState::None;
        self.return_to_project_actions(return_to);
    }

    pub(super) fn handle_pick_editor_prompt_key(&mut self, key: KeyEvent) -> Option<bool> {
        let PromptState::PickEditor {
            editors, selected, ..
        } = &mut self.prompt
        else {
            return None;
        };
        match self.bindings.lookup(&key, BindingScope::Palette) {
            Some(Action::CloseOverlay) => {
                self.prompt = PromptState::None;
                // The picker's instruction goes with the picker.
                self.clear_prompt_hint();
            }
            Some(Action::MoveDown) if *selected + 1 < editors.len() => *selected += 1,
            Some(Action::MoveUp) if *selected > 0 => *selected -= 1,
            Some(Action::Confirm) => self.open_selected_pick_editor(),
            _ => {}
        }
        Some(false)
    }

    pub(super) fn handle_manage_worktrees_prompt_key(&mut self, key: KeyEvent) -> Option<bool> {
        let PromptState::ManageWorktrees(prompt) = &mut self.prompt else {
            return None;
        };
        // Selection skips rows that cannot be acted on.
        match self.bindings.lookup(&key, BindingScope::Palette) {
            Some(Action::CloseOverlay) => self.close_worktree_manager(),
            Some(Action::MoveDown) => {
                let selectable =
                    manager_selectable_rows(&prompt.entries, &prompt.others, &prompt.leftovers);
                if let Some(current) = prompt.selected
                    && let Some(position) = selectable.iter().position(|row| *row == current)
                    && let Some(next) = selectable.get(position + 1)
                {
                    prompt.selected = Some(*next);
                } else if prompt.selected.is_none() {
                    prompt.selected = selectable.into_iter().next();
                }
            }
            Some(Action::MoveUp) => {
                let selectable =
                    manager_selectable_rows(&prompt.entries, &prompt.others, &prompt.leftovers);
                if let Some(current) = prompt.selected
                    && let Some(position) = selectable.iter().position(|row| *row == current)
                    && position > 0
                {
                    prompt.selected = Some(selectable[position - 1]);
                } else if prompt.selected.is_none() {
                    prompt.selected = selectable.into_iter().next();
                }
            }
            Some(Action::Confirm) => self.activate_manager_selection(),
            _ => {}
        }
        Some(false)
    }

    pub(super) fn handle_leftover_folder_actions_prompt_key(
        &mut self,
        key: KeyEvent,
    ) -> Option<bool> {
        let PromptState::LeftoverFolderActions(prompt) = &mut self.prompt else {
            return None;
        };
        let rows = prompt.actions.len();
        match self.bindings.lookup(&key, BindingScope::Palette) {
            Some(Action::CloseOverlay) => self.close_leftover_folder_actions(),
            Some(Action::MoveDown) if prompt.selected + 1 < rows => prompt.selected += 1,
            Some(Action::MoveUp) if prompt.selected > 0 => prompt.selected -= 1,
            Some(Action::Confirm) => self.activate_leftover_folder_action(),
            _ => {}
        }
        Some(false)
    }

    pub(super) fn handle_pick_project_worktree_prompt_key(
        &mut self,
        key: KeyEvent,
    ) -> std::option::Option<bool> {
        let PromptState::PickProjectWorktree(prompt) = &mut self.prompt else {
            return None;
        };
        match self.bindings.lookup(&key, BindingScope::Palette) {
            Some(Action::CloseOverlay) => self.prompt = PromptState::None,
            Some(Action::MoveDown) => {
                let selectable = selectable_project_worktree_indices(&prompt.entries);
                if let Some(current) = prompt.selected
                    && let Some(position) = selectable.iter().position(|idx| *idx == current)
                    && let Some(next) = selectable.get(position + 1)
                {
                    prompt.selected = Some(*next);
                } else if prompt.selected.is_none() {
                    prompt.selected = selectable.into_iter().next();
                }
            }
            Some(Action::MoveUp) => {
                let selectable = selectable_project_worktree_indices(&prompt.entries);
                if let Some(current) = prompt.selected
                    && let Some(position) = selectable.iter().position(|idx| *idx == current)
                    && position > 0
                {
                    prompt.selected = Some(selectable[position - 1]);
                } else if prompt.selected.is_none() {
                    prompt.selected = selectable.into_iter().next();
                }
            }
            Some(Action::Confirm) => self.open_selected_project_worktree_agent_prompt(),
            _ => {}
        }
        Some(false)
    }

    fn set_pick_editor_selection(&mut self, index: usize) {
        let count = match &self.prompt {
            PromptState::PickEditor { editors, .. } => editors.len(),
            _ => 0,
        };
        if count == 0 {
            return;
        }
        if let PromptState::PickEditor { selected, .. } = &mut self.prompt {
            *selected = index.min(count.saturating_sub(1));
        }
    }

    fn open_selected_pick_editor(&mut self) {
        let (editor, worktree, label) = if let PromptState::PickEditor {
            session_label,
            worktree_path,
            editors,
            selected,
        } = &self.prompt
        {
            (
                editors.get(*selected).cloned(),
                worktree_path.clone(),
                session_label.clone(),
            )
        } else {
            return;
        };
        self.prompt = PromptState::None;
        // The picker's instruction goes with the picker, so whatever the open
        // says takes the line rather than queueing behind it.
        self.clear_prompt_hint();
        if let Some(editor) = editor
            && let Err(e) = self.open_worktree_in_editor(&worktree, &label, &editor)
        {
            self.set_error(format!("{e:#}"));
        }
    }

    /// Land the manager's cursor on a clicked selectable row, ignoring headers,
    /// empty rows and rows an agent holds; returns whether it landed.
    fn set_manage_worktree_selection_from_visual_row(&mut self, visual_index: usize) -> bool {
        let selection = match &self.prompt {
            PromptState::ManageWorktrees(prompt) => {
                let rows = manage_worktree_visual_rows(
                    &prompt.entries,
                    &prompt.others,
                    &prompt.leftovers,
                    if prompt.loading {
                        Listing::Loading
                    } else {
                        Listing::Loaded
                    },
                    prompt.error.as_deref(),
                );
                rows.get(visual_index).and_then(|row| match row {
                    ManageWorktreeVisualRow::Entry(index)
                        if prompt.entries.get(*index).is_some_and(
                            dux_core::worktree_manager::ManagedWorktree::is_removable,
                        ) =>
                    {
                        Some(ManagerSelection::Worktree(*index))
                    }
                    ManageWorktreeVisualRow::Other(index)
                        if crate::app::own_startable_indices(&prompt.others)
                            .any(|own| own == *index) =>
                    {
                        Some(ManagerSelection::Own(*index))
                    }
                    ManageWorktreeVisualRow::Leftover(index) => {
                        Some(ManagerSelection::Leftover(*index))
                    }
                    _ => None,
                })
            }
            _ => None,
        };
        let Some(selection) = selection else {
            return false;
        };
        if let PromptState::ManageWorktrees(prompt) = &mut self.prompt {
            prompt.selected = Some(selection);
        }
        true
    }

    fn set_project_worktree_selection_from_visual_row(&mut self, visual_index: usize) {
        let entry_index = match &self.prompt {
            PromptState::PickProjectWorktree(prompt) => {
                let rows = project_worktree_visual_rows(
                    &prompt.entries,
                    if prompt.loading {
                        Listing::Loading
                    } else {
                        Listing::Loaded
                    },
                    prompt.error.as_deref(),
                );
                rows.get(visual_index).and_then(|row| match row {
                    ProjectWorktreeVisualRow::Entry(index)
                        if prompt
                            .entries
                            .get(*index)
                            .is_some_and(dux_core::worker::ProjectWorktreeEntry::is_selectable) =>
                    {
                        Some(*index)
                    }
                    _ => None,
                })
            }
            _ => None,
        };
        let Some(entry_index) = entry_index else {
            return;
        };
        if let PromptState::PickProjectWorktree(prompt) = &mut self.prompt {
            prompt.selected = Some(entry_index);
        }
    }

    fn open_selected_project_worktree_agent_prompt(&mut self) {
        let (project, entry) = match &self.prompt {
            PromptState::PickProjectWorktree(prompt) => {
                let Some(selected) = prompt.selected else {
                    self.set_error("No available worktree is selected.");
                    return;
                };
                let Some(entry) = prompt.entries.get(selected).cloned() else {
                    self.set_error("No available worktree is selected.");
                    return;
                };
                if let Some(reason) = entry.unavailable() {
                    self.set_error(dux_core::project_browser::worktree_unavailable_prose(
                        &reason,
                        &entry.path,
                        &prompt.project.name,
                    ));
                    return;
                }
                (prompt.project.clone(), entry)
            }
            _ => return,
        };

        let request = if entry.is_external() {
            external_worktree_request(project, &entry)
        } else {
            let managed_root = self.engine.paths.worktrees_root.join(&project.name);
            let default_name = entry
                .path
                .strip_prefix(&managed_root)
                .ok()
                .map(|relative| relative.to_string_lossy().to_string())
                .filter(|name| !name.is_empty())
                .unwrap_or_else(|| entry.display_name());
            CreateAgentRequest::ExistingManagedWorktree {
                project,
                worktree_path: entry.path.clone(),
                branch_name: entry.branch_name.clone(),
                custom_name: Some(default_name),
            }
        };
        {
            self.open_name_new_agent_prompt_for_request(request);
        }
    }

    /// The worktree manager's two "also delete the branch" boxes: the
    /// worktree removal's and the left-over folder delete's.
    pub(super) fn toggle_worktree_manager_branch_box(&mut self) {
        match &mut self.prompt {
            PromptState::ConfirmDeleteWorktree(prompt) if prompt.has_branch_checkbox() => {
                prompt.delete_branch = !prompt.delete_branch;
                prompt.focus = DeleteWorktreeFocus::Checkbox;
            }
            PromptState::ConfirmDeleteLeftoverFolder(prompt) if prompt.has_branch_checkbox() => {
                prompt.delete_branches = !prompt.delete_branches;
                prompt.focus = DeleteWorktreeFocus::Checkbox;
            }
            _ => {}
        }
    }

    pub(super) fn click_editor_item(&mut self, index: usize) {
        let double_click = self.register_mouse_click(MouseClickTarget::CommandPalette, Some(index));
        self.set_pick_editor_selection(index);
        if double_click {
            self.open_selected_pick_editor();
        }
    }

    pub(super) fn click_project_worktree_item(&mut self, index: usize) {
        let double_click = self.register_mouse_click(MouseClickTarget::CommandPalette, Some(index));
        self.set_project_worktree_selection_from_visual_row(index);
        if double_click {
            self.open_selected_project_worktree_agent_prompt();
        }
    }

    pub(super) fn click_manage_worktree_item(&mut self, index: usize) {
        let double_click = self.register_mouse_click(MouseClickTarget::CommandPalette, Some(index));
        let landed = self.set_manage_worktree_selection_from_visual_row(index);
        if landed && double_click {
            self.activate_manager_selection();
        }
    }

    /// A click on a left-over folder's action row selects it; a double click
    /// runs it, like every other picker.
    pub(super) fn click_leftover_folder_action_item(&mut self, index: usize) {
        let double_click = self.register_mouse_click(MouseClickTarget::CommandPalette, Some(index));
        let PromptState::LeftoverFolderActions(prompt) = &mut self.prompt else {
            return;
        };
        if index >= prompt.actions.len() {
            return;
        }
        prompt.selected = index;
        if double_click {
            self.activate_leftover_folder_action();
        }
    }
}

/// The request for an agent right in `entry`, one of the person's own
/// worktrees of `project`, named after its folder until the person renames it.
fn external_worktree_request(project: Project, entry: &ProjectWorktreeEntry) -> CreateAgentRequest {
    CreateAgentRequest::ExternalWorktree {
        project,
        worktree_path: entry.path.clone(),
        branch_name: entry.branch_name.clone(),
        custom_name: Some(entry.display_name()),
        agents: Vec::new(),
        projects: Vec::new(),
    }
}

/// The final for a manager removal failure, sharing the worktree-manager prose
/// directly instead of wrapping a full sentence after a colon.
fn worktree_removal_error_final(
    failure_path: &str,
    error: &dux_core::worktree_manager::RemovalError,
) -> dux_core::engine::Final {
    use dux_core::worktree_manager::RemovalError;
    match error {
        RemovalError::Mounted(prose) | RemovalError::InTheWay(prose) => {
            dux_core::engine::Final::error(prose.clone())
        }
        // The question about the programs in it, which opens its dialog.
        RemovalError::Programs(question) => {
            dux_core::wire::delete_failure_final((**question).clone())
        }
        RemovalError::LeftoverFolder(leftover) => {
            dux_core::logger::warn(&format!(
                "worktree removal left folder behind at {failure_path}: {leftover} ({})",
                leftover.git_error
            ));
            dux_core::engine::Final::error(leftover.prose())
        }
        RemovalError::Failed(message) => {
            dux_core::logger::warn(&format!(
                "could not remove worktree {failure_path}: {message}"
            ));
            let short = dux_core::home_path::shorten_home(std::path::Path::new(failure_path));
            dux_core::engine::Final::error(
                dux_core::prose::Prose::new()
                    .text("Could not remove the worktree at ")
                    .name(short)
                    .text(". Check the repository and try again; dux's log has the details."),
            )
        }
    }
}

/// The sentence for a worktree an agent works in: the shared refusal, and what
/// deleting a managed agent does to it.
fn attached_prose(short_path: &str) -> dux_core::prose::Prose {
    dux_core::worktree_manager::outcome_refusal_prose(
        short_path,
        &dux_core::worktree_manager::RemovalOutcome::Attached,
    )
    .expect("Attached is a refusal")
    .text(" Deleting a managed agent removes its worktree with it.")
}

/// The final for a manager removal, said from what actually happened, not what
/// the checkbox asked: `git branch -D` can refuse, and each refusal says why.
fn worktree_removal_final(
    display_path: &str,
    outcome: &dux_core::worktree_manager::RemovalOutcome,
) -> dux_core::engine::Final {
    use dux_core::worktree_manager::RemovalOutcome;
    let short = dux_core::home_path::shorten_home(std::path::Path::new(display_path));
    match outcome {
        RemovalOutcome::Attached => dux_core::engine::Final::warning(attached_prose(&short)),
        RemovalOutcome::NotManaged
        | RemovalOutcome::Busy { .. }
        | RemovalOutcome::BeingRemoved
        | RemovalOutcome::MakerUnknown
        | RemovalOutcome::NotHere(_) => {
            let prose = dux_core::worktree_manager::outcome_refusal_prose_listing(
                &short,
                outcome,
                dux_core::worktree_manager::ListAgain::Reopen,
            )
            .expect("every outcome but Removed is a refusal");
            dux_core::engine::Final::warning(prose)
        }
        RemovalOutcome::Removed { path, branch } => {
            let report = dux_core::worktree_manager::removal_report(
                &dux_core::home_path::shorten_home(path),
                branch.as_ref(),
            );
            removal_report_final(report)
        }
    }
}

/// The final that says what a removal report says: a warning when git kept a
/// branch it was asked to delete, else a success.
fn removal_report_final(
    report: dux_core::worktree_manager::RemovalReport,
) -> dux_core::engine::Final {
    if report.warning {
        dux_core::engine::Final::warning(report.message)
    } else {
        dux_core::engine::Final::info(report.message)
    }
}

/// The final for a left-over folder delete, keeping terminal UI actions and
/// shortened paths.
fn leftover_removal_final(
    display_path: &str,
    outcome: &dux_core::leftover_folders::LeftoverRemovalOutcome,
) -> dux_core::engine::Final {
    let short = dux_core::home_path::shorten_home(std::path::Path::new(display_path));
    if matches!(
        outcome,
        dux_core::leftover_folders::LeftoverRemovalOutcome::NotLeftover
    ) {
        return dux_core::engine::Final::warning(
            dux_core::prose::Prose::new()
                .text("Nothing was deleted: dux has no record of a left-over folder at ")
                .name(short)
                .text(". Reopen the worktree manager to see the current list."),
        );
    }
    let report = dux_core::leftover_folders::leftover_removal_report(&short, outcome);
    removal_report_final(report)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::app::test_support::{
        default_bindings, install_pick_editor_overlay, mouse, test_app,
    };
    use crate::app::{
        OverlayMouseLayout, PickProjectWorktreePrompt, ProjectWorktreeEntry,
        removable_worktree_indices,
    };
    use crate::editor::{DetectedEditor, EditorKind};
    use crate::numeric::usize_to_u16_wrapping;
    use crossterm::event::{MouseButton, MouseEventKind};
    use dux_core::worktree_manager::ManagedWorktree;
    use ratatui::crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
    use ratatui::layout::Rect;
    use std::path::PathBuf;

    /// The manager as a screen of text, with `entries` listed.
    fn manager_screen(entries: Vec<ManagedWorktree>) -> String {
        manager_screen_with(entries, Vec::new())
    }

    /// The manager as a screen of text, with `entries` and `others` listed.
    fn manager_screen_with(
        entries: Vec<ManagedWorktree>,
        others: Vec<ProjectWorktreeEntry>,
    ) -> String {
        let mut app = test_app(default_bindings());
        let project = app.engine.projects[0].clone();
        app.prompt = PromptState::ManageWorktrees(ManageWorktreesPrompt {
            return_to: None,
            project,
            entries,
            others,
            leftovers: Vec::new(),
            loading: false,
            selected: None,
            error: None,
        });
        let mut terminal =
            ratatui::Terminal::new(ratatui::backend::TestBackend::new(160, 40)).expect("terminal");
        terminal.draw(|frame| app.render(frame)).expect("render");
        let buf = terminal.backend().buffer().clone();
        (0..buf.area.height)
            .map(|y| {
                (0..buf.area.width)
                    .map(|x| buf[(x, y)].symbol().to_string())
                    .collect::<String>()
            })
            .collect::<Vec<_>>()
            .join("\n")
    }

    fn held_row(name: &str, attached: Option<&str>, busy: Option<&str>) -> ManagedWorktree {
        ManagedWorktree {
            path: PathBuf::from(format!("/srv/worktrees/demo/{name}")),
            label: format!("br-{name}"),
            branch: Some(format!("br-{name}")),
            maker: dux_core::worktree_manager::ManagerMaker::Dux,
            dirty: dux_core::worktree_manager::DirtyState::Clean,
            attached_session_id: attached.map(str::to_string),
            being_removed: false,
            place: dux_core::worktree_manager::ManagerPlace::ProjectFolder,
            busy: busy.map(str::to_string),
        }
    }

    /// A worktree its own agent holds reads "held by an agent", under that
    /// header, and no "in use" line: the agent that owns a worktree is not
    /// something else using it.
    #[test]
    fn an_agent_held_row_reads_held_by_an_agent_and_not_in_use() {
        let screen = manager_screen(vec![held_row("held", Some("s1"), None)]);
        let line = screen
            .lines()
            .find(|line| line.contains("br-held"))
            .expect("the row is listed");
        assert!(line.contains("held by an agent"), "{line}");
        assert!(!line.contains("in use"), "{line}");
        assert!(screen.contains("Held By An Agent"), "{screen}");
    }

    /// A worktree dux cannot tell it made is listed as what it is, never as
    /// one of dux's own.
    #[test]
    fn a_row_dux_cannot_tell_it_made_says_so() {
        let mut row = held_row("feature-x", None, None);
        row.maker = dux_core::worktree_manager::ManagerMaker::Unknown(
            dux_core::worker::MakerDoubt::InDuxFolder,
        );
        let screen = manager_screen(vec![row, held_row("free", None, None)]);
        let line = |branch: &str| {
            screen
                .lines()
                .find(|line| line.contains(branch))
                .unwrap_or_else(|| panic!("{branch} is listed:\n{screen}"))
                .to_string()
        };
        assert!(
            line("br-feature-x")
                .contains("dux cannot tell who made it: it is in dux's own worktree folder"),
            "{screen}"
        );
        assert!(!line("br-free").contains("cannot tell"), "{screen}");
    }

    /// A worktree dux made for another project sits under a heading of its own, saying whose
    /// it is, and one whose folder is gone stays removable, saying what its removal does.
    #[test]
    fn rows_not_removed_here_and_gone_folders_say_why() {
        let mut others = held_row("others", None, None);
        others.place = dux_core::worktree_manager::ManagerPlace::OtherProject {
            name: "other".to_string(),
        };
        let mut gone = held_row("gone", None, None);
        gone.dirty = dux_core::worktree_manager::DirtyState::NoFolder;
        let screen = manager_screen(vec![others, gone]);
        let line = |branch: &str| {
            screen
                .lines()
                .find(|line| line.contains(branch))
                .unwrap_or_else(|| panic!("{branch} is listed:\n{screen}"))
                .to_string()
        };
        let heading = screen
            .find("Made By dux, Not Removed Here")
            .unwrap_or_else(|| panic!("the heading is drawn:\n{screen}"));
        assert!(
            screen.find("br-others").is_some_and(|at| at > heading),
            "{screen}"
        );
        assert!(
            line("br-others").contains("dux made it for project"),
            "{screen}"
        );
        assert!(
            screen.find("br-gone").is_some_and(|at| at < heading),
            "a gone folder is removable:\n{screen}"
        );
        assert!(
            line("br-gone").contains("Its folder is not there"),
            "{screen}"
        );
        assert!(!line("br-gone").contains("uncommitted"), "{screen}");
    }

    /// One of the worktrees the manager lists but never removes, at
    /// `/srv/own/<name>` on branch `name`, made by `made_by`.
    fn other_row(name: &str, made_by: dux_core::worker::WorktreeMaker) -> ProjectWorktreeEntry {
        ProjectWorktreeEntry {
            path: PathBuf::from(format!("/srv/own/{name}")),
            branch_name: name.to_string(),
            branch: Some(name.to_string()),
            made_by,
            checkout: None,
            holder: None,
            folder: dux_core::worker::WorktreeFolder::OutsideDuxFolder,
            made_for_other: None,
            folder_gone: false,
            locked: false,
        }
    }

    /// The person's own worktrees and the ones dux cannot tell who made sit in
    /// groups of their own: an own one an agent can start in is selectable, one
    /// that cannot says why in the engine's caption, and one dux cannot tell
    /// who made says why it cannot tell; neither is ever a removable row.
    #[test]
    fn the_persons_worktrees_and_those_of_unknown_maker_are_listed_apart_saying_why() {
        use dux_core::worker::{MakerDoubt, WorktreeHolder, WorktreeMaker};
        let mut gone = other_row("gone-own", WorktreeMaker::Person);
        gone.folder_gone = true;
        let mut taken = other_row("taken-own", WorktreeMaker::Person);
        taken.holder = Some(WorktreeHolder {
            session_id: "s9".to_string(),
            name: "fixer".to_string(),
        });
        let others = vec![
            other_row("mine-own", WorktreeMaker::Person),
            gone,
            taken,
            other_row("linked-in", WorktreeMaker::Unknown(MakerDoubt::ThroughLink)),
        ];
        let entries = vec![held_row("free", None, None)];
        assert_eq!(
            manager_selectable_rows(&entries, &others, &[]),
            vec![ManagerSelection::Worktree(0), ManagerSelection::Own(0)]
        );
        let screen = manager_screen_with(entries, others);
        let line = |name: &str| {
            screen
                .lines()
                .find(|line| line.contains(name))
                .unwrap_or_else(|| panic!("{name} is listed:\n{screen}"))
                .to_string()
        };
        assert!(screen.contains("Your Own Worktrees"), "{screen}");
        assert!(
            screen.contains("dux Cannot Tell Who Made These"),
            "{screen}"
        );
        assert!(line("gone-own").contains("Its folder is gone."), "{screen}");
        assert!(
            line("taken-own").contains("Agent  fixer  already works in it."),
            "{screen}"
        );
        assert!(
            line("linked-in").contains("dux cannot tell who made it: it is reached through a link"),
            "{screen}"
        );
        let own = screen.find("Your Own Worktrees").expect("own heading");
        let unknown = screen.find("dux Cannot Tell").expect("unknown heading");
        let row_at = |name: &str| screen.find(name).expect("row");
        assert!(own < row_at("mine-own") && row_at("taken-own") < unknown);
        assert!(unknown < row_at("linked-in"));
    }

    /// A worktree of the person's an agent can start in offers exactly that
    /// and copying its path, and starting one asks for the agent's name for
    /// an agent right in that worktree; nothing there removes it.
    #[test]
    fn an_own_worktree_offers_starting_an_agent_in_it_and_copying_its_path() {
        let mut app = test_app(default_bindings());
        open_manager(&mut app, Vec::new());
        if let PromptState::ManageWorktrees(prompt) = &mut app.prompt {
            prompt.others = vec![other_row(
                "mine-own",
                dux_core::worker::WorktreeMaker::Person,
            )];
            prompt.selected = Some(ManagerSelection::Own(0));
        }
        app.handle_key(key(KeyCode::Enter)).unwrap();
        let PromptState::OwnWorktreeActions(actions) = &app.prompt else {
            panic!("expected the worktree's actions, got {:?}", app.prompt);
        };
        assert_eq!(
            actions
                .actions
                .iter()
                .map(|action| action.label())
                .collect::<Vec<_>>(),
            vec!["New agent in this worktree…", "Copy path"]
        );

        app.handle_key(key(KeyCode::Enter)).unwrap();
        match &app.prompt {
            PromptState::NameNewAgent { request, input, .. } => match request {
                CreateAgentRequest::ExternalWorktree {
                    worktree_path,
                    branch_name,
                    ..
                } => {
                    assert_eq!(worktree_path, &PathBuf::from("/srv/own/mine-own"));
                    assert_eq!(branch_name, "mine-own");
                    assert_eq!(input.text, "mine-own");
                }
                other => panic!("expected an agent in the person's worktree, got {other:?}"),
            },
            other => panic!("expected the naming prompt, got {other:?}"),
        }
    }

    /// The new-agent picker names the agent working in a worktree by its
    /// name, never its id, and lists a worktree dux cannot tell who made under
    /// a heading of its own, never among those that already have an agent,
    /// saying why dux cannot tell.
    #[test]
    fn the_picker_names_the_holding_agent_and_sets_apart_a_worktree_of_unknown_maker() {
        use dux_core::worker::{MakerDoubt, WorktreeHolder, WorktreeMaker};
        let mut app = test_app(default_bindings());
        let project = app.engine.projects[0].clone();
        let mut held = other_row("held-one", WorktreeMaker::Dux);
        held.folder = dux_core::worker::WorktreeFolder::ProjectFolder;
        held.holder = Some(WorktreeHolder {
            session_id: "9f1c2d3e-uuid".to_string(),
            name: "tidy-otter".to_string(),
        });
        let linked = other_row("linked-in", WorktreeMaker::Unknown(MakerDoubt::ThroughLink));
        app.prompt = PromptState::PickProjectWorktree(PickProjectWorktreePrompt {
            project,
            entries: vec![held, linked],
            loading: false,
            selected: None,
            error: None,
        });
        let mut terminal =
            ratatui::Terminal::new(ratatui::backend::TestBackend::new(160, 40)).expect("terminal");
        terminal.draw(|frame| app.render(frame)).expect("render");
        let screen = crate::app::test_support::screen(terminal.backend().buffer());
        let line = |name: &str| {
            screen
                .lines()
                .find(|line| line.contains(name))
                .unwrap_or_else(|| panic!("{name} is listed:\n{screen}"))
                .to_string()
        };
        assert!(line("held-one").contains("tidy-otter"), "{screen}");
        assert!(!screen.contains("9f1c2d3e-uuid"), "{screen}");
        assert!(
            line("linked-in").contains("dux cannot tell who made it: it is reached through a link"),
            "{screen}"
        );
        let at = |text: &str| {
            screen
                .find(text)
                .unwrap_or_else(|| panic!("{text}:\n{screen}"))
        };
        assert!(at("dux Cannot Tell Who Made These") < at("linked-in"));
        assert!(at("linked-in") < at("Already Has Agent"));
        assert!(at("Already Has Agent") < at("held-one"));
    }

    /// Held by its agent AND used by something else: both are said.
    #[test]
    fn an_agent_held_row_something_else_uses_says_both() {
        let screen = manager_screen(vec![held_row(
            "both",
            Some("s1"),
            Some("a terminal open in it"),
        )]);
        let line = screen
            .lines()
            .find(|line| line.contains("br-both"))
            .expect("the row is listed");
        assert!(line.contains("held by an agent"), "{line}");
        assert!(line.contains("in use: a terminal open in it"), "{line}");
    }

    /// No agent holds it, something uses it: "in use", as before.
    #[test]
    fn a_row_no_agent_holds_but_something_uses_reads_in_use() {
        let screen = manager_screen(vec![held_row("busy", None, Some("a terminal open in it"))]);
        let line = screen
            .lines()
            .find(|line| line.contains("br-busy"))
            .expect("the row is listed");
        assert!(line.contains("in use: a terminal open in it"), "{line}");
        assert!(!line.contains("held by an agent"), "{line}");
    }

    #[test]
    fn the_listing_spinner_survives_the_busy_timeout_and_is_retired_by_its_final() {
        // The TUI keeps several op registries of its own, in the App rather than
        // the engine, and liveness must not be derived by enumerating them: this
        // spinner would be replaced by a false "timed out" twenty seconds in.
        // The App registers into the ENGINE's live-key set, which is the same set
        // the App's status controller retires from, so there is one mechanism
        // rather than one per layer.
        let mut app = test_app(default_bindings());
        let project = app.engine.projects[0].clone();
        app.begin_manage_worktrees_for_project(project, None);

        let op_id = app
            .pending_worktree_ops
            .keys()
            .next()
            .cloned()
            .expect("the listing op is registered");
        assert!(app.engine.status_op_is_live(&op_id));

        let t0 = std::time::Instant::now();
        let changes = app.status.tick(
            t0 + dux_core::statusline::BUSY_TIMEOUT * 2,
            dux_core::statusline::BUSY_TIMEOUT,
        );
        assert!(
            changes.upgraded.is_empty(),
            "a listing that is still running must not be reported as timed out"
        );
        assert_eq!(app.status.snapshot()[0].tone, "busy");

        // The op resolves the way the completion handler resolves it.
        let op = app
            .pending_worktree_ops
            .remove(&op_id)
            .expect("the op is still there");
        let resolved = op.resolve(&WorktreesFinalOutcome::Loaded);
        app.apply_reaction(resolved.into_reaction());
        assert!(
            !app.engine.status_op_is_live(&op_id),
            "and its final retires the registration"
        );
    }

    fn row(
        name: &str,
        branch: Option<&str>,
        agent: Option<&str>,
        state: crate::app::test_support::WorktreeState,
    ) -> ManagedWorktree {
        ManagedWorktree {
            path: PathBuf::from(format!("/tmp/worktrees/demo/{name}")),
            label: branch.unwrap_or("detached abc1234").to_string(),
            branch: branch.map(str::to_string),
            maker: dux_core::worktree_manager::ManagerMaker::Dux,
            dirty: state,
            attached_session_id: agent.map(str::to_string),
            being_removed: false,
            place: dux_core::worktree_manager::ManagerPlace::ProjectFolder,
            busy: None,
        }
    }

    fn manager(entries: Vec<ManagedWorktree>) -> ManageWorktreesPrompt {
        let mut app = test_app(default_bindings());
        let project = app.engine.projects[0].clone();
        app.prompt = PromptState::None;
        ManageWorktreesPrompt {
            return_to: None,
            project,
            selected: removable_worktree_indices(&entries)
                .into_iter()
                .next()
                .map(ManagerSelection::Worktree),
            entries,
            others: Vec::new(),
            leftovers: Vec::new(),
            loading: false,
            error: None,
        }
    }

    fn open_manager(app: &mut App, entries: Vec<ManagedWorktree>) {
        let project = app.engine.projects[0].clone();
        let mut prompt = manager(entries);
        prompt.project = project;
        app.prompt = PromptState::ManageWorktrees(prompt);
    }

    fn key(code: KeyCode) -> KeyEvent {
        KeyEvent::new(code, KeyModifiers::NONE)
    }

    #[test]
    fn only_free_worktrees_are_selectable_and_held_ones_are_still_listed() {
        let entries = vec![
            row(
                "held",
                Some("held"),
                Some("session-1"),
                crate::app::test_support::WorktreeState::Clean,
            ),
            row(
                "free",
                Some("free"),
                None,
                crate::app::test_support::WorktreeState::Clean,
            ),
        ];
        assert_eq!(removable_worktree_indices(&entries), vec![1]);
        let rows = manage_worktree_visual_rows(&entries, &[], &[], Listing::Loaded, None);
        assert!(
            rows.iter()
                .any(|r| matches!(r, ManageWorktreeVisualRow::Entry(0))),
            "an attached worktree is listed, not hidden: {rows:?}"
        );
    }

    #[test]
    fn picking_a_free_worktree_opens_the_confirmation_with_the_branch_checkbox_on() {
        let mut app = test_app(default_bindings());
        open_manager(
            &mut app,
            vec![row(
                "free",
                Some("free"),
                None,
                crate::app::test_support::WorktreeState::Clean,
            )],
        );
        app.confirm_delete_selected_worktree();
        let PromptState::ConfirmDeleteWorktree(prompt) = &app.prompt else {
            panic!("expected the confirmation, got {:?}", app.prompt);
        };
        assert!(
            prompt.delete_branch,
            "the branch checkbox defaults ON, matching the web dialog"
        );
        assert_eq!(prompt.branch.as_deref(), Some("free"));
        assert_eq!(
            prompt.focus,
            DeleteWorktreeFocus::Cancel,
            "the safe control has focus"
        );
    }

    #[test]
    fn picking_an_attached_worktree_is_refused_rather_than_confirmed() {
        let mut app = test_app(default_bindings());
        let entries = vec![row(
            "held",
            Some("held"),
            Some("session-1"),
            crate::app::test_support::WorktreeState::Clean,
        )];
        let mut prompt = manager(entries);
        prompt.selected = Some(ManagerSelection::Worktree(0));
        app.prompt = PromptState::ManageWorktrees(prompt);
        app.confirm_delete_selected_worktree();
        assert!(
            matches!(app.prompt, PromptState::ManageWorktrees(_)),
            "the manager stays open"
        );
        assert_eq!(
            app.status.message(),
            "An agent is working in /tmp/worktrees/demo/held, or one is being created on it. \
             Delete that agent first (deleting a standalone agent leaves its folder in place). \
             Deleting a managed agent removes its worktree with it."
        );
    }

    #[test]
    fn a_removal_for_a_project_no_longer_in_dux_says_what_to_do() {
        let mut app = test_app(default_bindings());
        open_manager(
            &mut app,
            vec![row(
                "free",
                Some("free"),
                None,
                crate::app::test_support::WorktreeState::Clean,
            )],
        );
        if let PromptState::ManageWorktrees(prompt) = &mut app.prompt {
            prompt.project.id = "gone".to_string();
        }
        app.confirm_delete_selected_worktree();
        app.resolve_confirm_delete_worktree(ConfirmAnswer::Confirm);
        assert_eq!(
            app.status.message(),
            "Nothing was removed: the project that owned /tmp/worktrees/demo/free is no longer \
             in dux. Add the project again to manage its worktrees."
        );
    }

    #[test]
    fn the_line_shown_while_a_removal_runs_names_the_folder_as_a_chip() {
        let (mut app, _repo, worktree) =
            app_with_a_real_worktree(dux_core::worktree_manager::BranchRemoval::Keep);
        app.resolve_confirm_delete_worktree(ConfirmAnswer::Confirm);
        let (_, _, busy) = app
            .status
            .most_recent_tui_status()
            .expect("the removal's busy line");
        assert!(
            busy.message().starts_with("Removing the worktree at "),
            "{}",
            busy.message()
        );
        assert!(
            busy.segments().is_some_and(|segments| segments.contains(
                &dux_core::prose::ProseSegment::Name {
                    // The listing reports the folder as git resolves it, which
                    // differs from the spelling the test built when the
                    // temporary folder sits behind a symbolic link (macOS).
                    name: dux_core::home_path::shorten_home(&worktree.canonicalize().unwrap()),
                    quoted: false,
                }
            )),
            "{:?}",
            busy.segments()
        );
        wait_for_status(&mut app, "Removed the worktree");
    }

    #[test]
    fn a_detached_worktree_has_no_branch_checkbox() {
        let mut app = test_app(default_bindings());
        open_manager(
            &mut app,
            vec![row(
                "loose",
                None,
                None,
                crate::app::test_support::WorktreeState::Clean,
            )],
        );
        app.confirm_delete_selected_worktree();
        let PromptState::ConfirmDeleteWorktree(prompt) = &app.prompt else {
            panic!("expected the confirmation");
        };
        assert!(prompt.branch.is_none());
        assert!(
            !prompt.has_branch_checkbox(),
            "there is no branch to keep or delete, so no checkbox is offered"
        );
    }

    #[test]
    fn space_toggles_the_focused_checkbox_and_movement_only_moves_focus() {
        let mut app = test_app(default_bindings());
        open_manager(
            &mut app,
            vec![row(
                "free",
                Some("free"),
                None,
                crate::app::test_support::WorktreeState::Clean,
            )],
        );
        app.confirm_delete_selected_worktree();
        // Focus moves Cancel -> Delete -> Checkbox with the horizontal key.
        app.handle_key(key(KeyCode::Right)).unwrap();
        app.handle_key(key(KeyCode::Right)).unwrap();
        let PromptState::ConfirmDeleteWorktree(prompt) = &app.prompt else {
            panic!("expected the confirmation");
        };
        assert_eq!(prompt.focus, DeleteWorktreeFocus::Checkbox);
        assert!(prompt.delete_branch, "moving focus never changes a value");
        app.handle_key(key(KeyCode::Char(' '))).unwrap();
        let PromptState::ConfirmDeleteWorktree(prompt) = &app.prompt else {
            panic!("expected the confirmation");
        };
        assert!(!prompt.delete_branch, "Space toggles the focused checkbox");
    }

    #[test]
    fn the_focus_ring_skips_the_checkbox_when_there_is_no_branch() {
        let mut app = test_app(default_bindings());
        open_manager(
            &mut app,
            vec![row(
                "loose",
                None,
                None,
                crate::app::test_support::WorktreeState::Clean,
            )],
        );
        app.confirm_delete_selected_worktree();
        app.handle_key(key(KeyCode::Right)).unwrap();
        app.handle_key(key(KeyCode::Right)).unwrap();
        let PromptState::ConfirmDeleteWorktree(prompt) = &app.prompt else {
            panic!("expected the confirmation");
        };
        assert_eq!(
            prompt.focus,
            DeleteWorktreeFocus::Cancel,
            "a two-stop ring comes back to Cancel"
        );
    }

    #[test]
    fn escape_abandons_the_confirmation_and_returns_to_the_manager() {
        let mut app = test_app(default_bindings());
        open_manager(
            &mut app,
            vec![row(
                "free",
                Some("free"),
                None,
                crate::app::test_support::WorktreeState::Clean,
            )],
        );
        app.confirm_delete_selected_worktree();
        app.handle_key(key(KeyCode::Esc)).unwrap();
        assert!(
            matches!(app.prompt, PromptState::ManageWorktrees(_)),
            "Esc abandons the removal and puts the list back, got {:?}",
            app.prompt
        );
    }

    #[test]
    fn cancelling_says_nothing_was_touched() {
        let mut app = test_app(default_bindings());
        open_manager(
            &mut app,
            vec![row(
                "free",
                Some("free"),
                None,
                crate::app::test_support::WorktreeState::Clean,
            )],
        );
        app.confirm_delete_selected_worktree();
        app.handle_key(key(KeyCode::Enter)).unwrap();
        assert!(matches!(app.prompt, PromptState::ManageWorktrees(_)));
        assert!(
            app.status.message().contains("unchanged"),
            "got {:?}",
            app.status.message()
        );
    }

    /// Confirming closes every overlay rather than putting the manager back,
    /// and that is a decision. See `resolve_confirm_delete_worktree`.
    #[test]
    fn confirming_the_removal_closes_the_overlay_rather_than_relisting() {
        let mut app = test_app(default_bindings());
        open_manager(
            &mut app,
            vec![row(
                "free",
                Some("free"),
                None,
                crate::app::test_support::WorktreeState::Clean,
            )],
        );
        app.confirm_delete_selected_worktree();
        app.handle_key(key(KeyCode::Right)).unwrap();
        app.handle_key(key(KeyCode::Enter)).unwrap();
        assert!(
            matches!(app.prompt, PromptState::None),
            "the removal's own status is the report, and a fresh listing's Busy \
             would fight it on the one status line, got {:?}",
            app.prompt
        );
    }

    /// Drive the whole surface against a real repository: the manager's
    /// listing, the confirmation, and the background removal.
    ///
    /// Returns the app, the repo path and the worktree path, with the
    /// confirmation open on the one removable worktree.
    fn app_with_a_real_worktree(
        branch_removal: dux_core::worktree_manager::BranchRemoval,
    ) -> (App, PathBuf, PathBuf) {
        let mut app = test_app(default_bindings());
        let project = app.engine.projects[0].clone();
        let repo = PathBuf::from(&project.path);
        let worktree = app
            .engine
            .paths
            .worktrees_root
            .join(&project.name)
            .join("free");
        dux_core::test_git::add_dux_worktree(
            &repo,
            "free",
            &worktree,
            &app.engine.paths.sessions_db_path,
            &project.id,
        );

        // Load the manager the way the palette command does, then wait for the
        // listing worker (a real dependency, bounded).
        app.begin_manage_worktrees_for_project(project, None);
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(10);
        loop {
            app.drain_events();
            let loaded = matches!(&app.prompt, PromptState::ManageWorktrees(p) if !p.loading);
            if loaded || std::time::Instant::now() > deadline {
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(10));
        }
        let PromptState::ManageWorktrees(prompt) = &app.prompt else {
            panic!("the manager must still be open, got {:?}", app.prompt);
        };
        assert!(!prompt.loading, "the listing must have arrived");
        assert_eq!(
            prompt.entries.len(),
            1,
            "only the managed worktree is listed: {:?}",
            prompt.entries
        );

        app.confirm_delete_selected_worktree();
        if let PromptState::ConfirmDeleteWorktree(prompt) = &mut app.prompt {
            prompt.delete_branch =
                branch_removal == dux_core::worktree_manager::BranchRemoval::Delete;
        } else {
            panic!("the confirmation must be open");
        }
        (app, repo, worktree)
    }

    fn wait_for_status(app: &mut App, needle: &str) -> String {
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(10);
        loop {
            app.drain_events();
            let message = app.status.message().clone();
            if message.contains(needle) || std::time::Instant::now() > deadline {
                return message;
            }
            std::thread::sleep(std::time::Duration::from_millis(10));
        }
    }

    fn branch_exists(repo: &std::path::Path, branch: &str) -> bool {
        dux_core::test_git::fixture_git()
            .arg("-C")
            .arg(repo)
            .args([
                "show-ref",
                "--verify",
                "--quiet",
                &format!("refs/heads/{branch}"),
            ])
            .status()
            .unwrap()
            .success()
    }

    #[test]
    fn removing_a_worktree_with_the_checkbox_on_takes_the_branch_too() {
        let (mut app, repo, worktree) =
            app_with_a_real_worktree(dux_core::worktree_manager::BranchRemoval::Delete);
        app.resolve_confirm_delete_worktree(ConfirmAnswer::Confirm);
        let message = wait_for_status(&mut app, "Removed the worktree");
        assert!(!worktree.exists(), "the worktree directory must be gone");
        assert!(!branch_exists(&repo, "free"), "the branch must be gone");
        assert!(
            message.contains("deleted its branch \"free\""),
            "the final says what happened to the branch: {message}"
        );
    }

    #[test]
    fn removing_a_worktree_with_the_checkbox_off_keeps_the_branch() {
        let (mut app, repo, worktree) =
            app_with_a_real_worktree(dux_core::worktree_manager::BranchRemoval::Keep);
        app.resolve_confirm_delete_worktree(ConfirmAnswer::Confirm);
        let message = wait_for_status(&mut app, "Removed the worktree");
        assert!(!worktree.exists(), "the worktree directory must be gone");
        assert!(branch_exists(&repo, "free"), "the branch must survive");
        assert!(
            message.contains("you did not ask for it"),
            "the branch was kept BY CHOICE here, not by provenance: {message}"
        );
    }

    fn leftover(
        name: &str,
        branches: &[&str],
        provenance: Option<dux_core::model::BranchProvenance>,
        busy: Option<&str>,
    ) -> dux_core::leftover_folders::LeftoverFolder {
        dux_core::leftover_folders::LeftoverFolder {
            folder_present: true,
            path: PathBuf::from(format!("/tmp/worktrees/demo/{name}")),
            branches: branches.iter().map(|b| (*b).to_string()).collect(),
            undeletable: Vec::new(),
            provenance,
            left_by: if provenance.is_some() {
                dux_core::leftover_folders::LeftBy::Agent
            } else {
                dux_core::leftover_folders::LeftBy::Manager
            },
            busy: busy.map(str::to_string),
        }
    }

    /// The manager open on `leftovers` alone, the cursor on the first.
    fn open_manager_on_leftovers(
        app: &mut App,
        leftovers: Vec<dux_core::leftover_folders::LeftoverFolder>,
    ) {
        let mut prompt = manager(Vec::new());
        prompt.project = app.engine.projects[0].clone();
        prompt.selected = crate::app::manager_selectable_rows(&[], &[], &leftovers)
            .into_iter()
            .next();
        prompt.leftovers = leftovers;
        app.prompt = PromptState::ManageWorktrees(prompt);
    }

    fn screen_of(app: &mut App) -> String {
        let mut terminal =
            ratatui::Terminal::new(ratatui::backend::TestBackend::new(160, 40)).expect("terminal");
        terminal.draw(|frame| app.render(frame)).expect("render");
        let buf = terminal.backend().buffer().clone();
        (0..buf.area.height)
            .map(|y| {
                (0..buf.area.width)
                    .map(|x| buf[(x, y)].symbol().to_string())
                    .collect::<String>()
            })
            .collect::<Vec<_>>()
            .join("\n")
    }

    /// A left-over folder is listed under its own header with the branch it
    /// kept and why it is there; a busy one says what is using it instead.
    #[test]
    fn a_left_over_folder_is_listed_with_its_kept_branch_and_why() {
        let mut app = test_app(default_bindings());
        open_manager_on_leftovers(
            &mut app,
            vec![
                leftover("stuck", &["feat"], None, None),
                leftover("busy", &[], None, Some("a terminal open in it")),
            ],
        );
        let screen = screen_of(&mut app);
        assert!(screen.contains("Left Over After A Delete"), "{screen}");
        let line = |name: &str| {
            screen
                .lines()
                .find(|line| line.contains(name))
                .unwrap_or_else(|| panic!("{name} is listed: {screen}"))
                .to_string()
        };
        let stuck = line("stuck");
        assert!(stuck.contains("kept: feat"), "{stuck}");
        assert!(
            stuck.contains("something was still writing into it"),
            "{stuck}"
        );
        let busy = line("busy  ");
        assert!(busy.contains("in use: a terminal open in it"), "{busy}");
        assert!(!busy.contains("kept:"), "no branch, no kept label: {busy}");
        assert!(
            screen.contains("actions"),
            "the confirm hint says what Enter does on this row: {screen}"
        );
    }

    #[test]
    fn enter_on_a_left_over_row_opens_its_actions() {
        let mut app = test_app(default_bindings());
        open_manager_on_leftovers(&mut app, vec![leftover("stuck", &["feat"], None, None)]);
        app.handle_key(key(KeyCode::Enter)).unwrap();
        let PromptState::LeftoverFolderActions(prompt) = &app.prompt else {
            panic!("expected the folder's actions, got {:?}", app.prompt);
        };
        assert_eq!(
            prompt.actions,
            vec![
                LeftoverFolderAction::CopyPath,
                LeftoverFolderAction::DeleteFolder
            ]
        );
        app.handle_key(key(KeyCode::Esc)).unwrap();
        assert!(
            matches!(app.prompt, PromptState::ManageWorktrees(_)),
            "closing the actions puts the manager back, got {:?}",
            app.prompt
        );
    }

    /// Copying a left-over folder's path confirms with a sentence, the same
    /// shape every other path copy uses.
    #[test]
    fn copying_a_left_over_folders_path_says_folder_path_copied() {
        let mut app = test_app(default_bindings());
        app.clipboard = crate::clipboard::Clipboard::from_fn(|_| Ok(()));
        open_manager_on_leftovers(&mut app, vec![leftover("stuck", &["feat"], None, None)]);
        app.activate_manager_selection();
        app.handle_key(key(KeyCode::Enter)).unwrap();
        let message = wait_for_status(&mut app, "Folder's path copied to clipboard.");
        assert_eq!(message, "Folder's path copied to clipboard.");
        assert_eq!(app.status.tone(), crate::statusline::StatusTone::Info);
    }

    #[test]
    fn a_busy_left_over_folder_offers_copy_path_and_no_delete() {
        let mut app = test_app(default_bindings());
        open_manager_on_leftovers(
            &mut app,
            vec![leftover("stuck", &[], None, Some("a terminal open in it"))],
        );
        app.activate_manager_selection();
        let PromptState::LeftoverFolderActions(prompt) = &app.prompt else {
            panic!("expected the folder's actions, got {:?}", app.prompt);
        };
        assert_eq!(prompt.actions, vec![LeftoverFolderAction::CopyPath]);
    }

    /// The manager open on one left-over folder, its delete confirmation up.
    fn open_leftover_delete(
        app: &mut App,
        branches: &[&str],
        provenance: Option<dux_core::model::BranchProvenance>,
    ) {
        open_manager_on_leftovers(app, vec![leftover("stuck", branches, provenance, None)]);
        app.activate_manager_selection();
        app.handle_key(key(KeyCode::Down)).unwrap();
        app.handle_key(key(KeyCode::Enter)).unwrap();
        assert!(
            matches!(app.prompt, PromptState::ConfirmDeleteLeftoverFolder(_)),
            "Delete folder… opens the confirmation, got {:?}",
            app.prompt
        );
    }

    fn leftover_confirm(app: &App) -> &ConfirmDeleteLeftoverFolderPrompt {
        let PromptState::ConfirmDeleteLeftoverFolder(prompt) = &app.prompt else {
            panic!("expected the confirmation, got {:?}", app.prompt);
        };
        prompt
    }

    #[test]
    fn a_left_over_delete_for_a_project_no_longer_in_dux_says_what_to_do() {
        let mut app = test_app(default_bindings());
        open_leftover_delete(&mut app, &[], None);
        if let PromptState::ConfirmDeleteLeftoverFolder(prompt) = &mut app.prompt {
            prompt.previous.previous.project.id = "gone".to_string();
        }
        app.resolve_confirm_delete_leftover_folder(ConfirmAnswer::Confirm);
        assert_eq!(
            app.status.message(),
            "Nothing was deleted: the project that owned /tmp/worktrees/demo/stuck is no longer \
             in dux. Add the project again to manage its left-over folders."
        );
    }

    #[test]
    fn the_branch_box_is_ticked_for_a_dux_branch_and_unticked_for_the_users() {
        use dux_core::model::BranchProvenance;
        for (provenance, ticked) in [
            (None, true),
            (Some(BranchProvenance::CreatedByDux), true),
            (Some(BranchProvenance::AttachedExisting), false),
        ] {
            let mut app = test_app(default_bindings());
            open_leftover_delete(&mut app, &["feat"], provenance);
            let prompt = leftover_confirm(&app);
            assert_eq!(prompt.delete_branches, ticked, "{provenance:?}");
            assert_eq!(prompt.focus, DeleteWorktreeFocus::Cancel);
            let screen = screen_of(&mut app);
            assert_eq!(
                screen.contains("existed before the agent"),
                !ticked,
                "only a branch that predates its agent is warned about: {screen}"
            );
            assert!(
                !screen.contains("unpushed"),
                "no unpushed-commit count here: {screen}"
            );
        }
    }

    #[test]
    fn space_toggles_the_left_over_branch_box_and_escape_abandons() {
        let mut app = test_app(default_bindings());
        open_leftover_delete(&mut app, &["feat"], None);
        app.handle_key(key(KeyCode::Right)).unwrap();
        app.handle_key(key(KeyCode::Right)).unwrap();
        assert_eq!(leftover_confirm(&app).focus, DeleteWorktreeFocus::Checkbox);
        assert!(leftover_confirm(&app).delete_branches);
        app.handle_key(key(KeyCode::Char(' '))).unwrap();
        assert!(!leftover_confirm(&app).delete_branches);

        app.handle_key(key(KeyCode::Esc)).unwrap();
        assert!(
            matches!(app.prompt, PromptState::LeftoverFolderActions(_)),
            "Escape steps back to the folder's actions, got {:?}",
            app.prompt
        );
        assert!(
            app.status.message().contains("unchanged"),
            "got {:?}",
            app.status.message()
        );
    }

    /// The rows inside the dialog framed with `title`, each cut to the columns
    /// inside its frame and trimmed, joined with single spaces: a wrapped
    /// sentence reads as one, and a run of spaces inside a row survives.
    fn dialog_rows(screen: &str, title: &str) -> String {
        let grid: Vec<Vec<char>> = screen.lines().map(|line| line.chars().collect()).collect();
        let edge: Vec<char> = format!("\u{256d}{title}").chars().collect();
        let (top, left) = grid
            .iter()
            .enumerate()
            .find_map(|(y, row)| {
                row.windows(edge.len())
                    .position(|window| window == edge.as_slice())
                    .map(|x| (y, x))
            })
            .unwrap_or_else(|| panic!("no dialog titled {title:?}:\n{screen}"));
        let right = (left + 1..grid[top].len())
            .find(|&x| grid[top][x] == '\u{256e}')
            .expect("the dialog's top-right corner");
        let bottom = (top + 1..grid.len())
            .find(|&y| grid[y].get(left) == Some(&'\u{2570}'))
            .expect("the dialog's bottom-left corner");
        (top + 1..bottom)
            .map(|y| grid[y][left + 1..right].iter().collect::<String>())
            .map(|row| row.trim().to_string())
            .filter(|row| !row.is_empty())
            .collect::<Vec<_>>()
            .join(" ")
    }

    /// The sentence after the folder's chip in a dialog body.
    fn text_after_the_chip(body: &dux_core::prose::Prose) -> String {
        body.segments()
            .iter()
            .filter_map(|segment| match segment {
                dux_core::prose::ProseSegment::Text(text) => Some(text.trim().to_string()),
                dux_core::prose::ProseSegment::Name { .. } => None,
            })
            .next_back()
            .expect("the body has text after the chip")
    }

    #[test]
    fn a_folder_the_managers_own_removal_left_is_described_as_such_in_one_sentence() {
        let mut app = test_app(default_bindings());
        open_leftover_delete(&mut app, &["feat"], None);
        let text = dialog_rows(&screen_of(&mut app), "Delete Left-Over Folder");
        assert!(
            text.contains(&text_after_the_chip(
                &dux_core::leftover_folders::delete_dialog_body(
                    "/x",
                    dux_core::leftover_folders::FolderOnDisk::Present,
                    dux_core::leftover_folders::LeftBy::Manager,
                )
            )),
            "the shared body, worded for the manager's removal, with no run of spaces: {text}"
        );
        assert!(!text.contains("its agent was deleted"), "{text}");
    }

    #[test]
    fn the_branch_sentence_follows_the_box() {
        let mut app = test_app(default_bindings());
        open_leftover_delete(&mut app, &["feat"], None);
        let text = dialog_rows(&screen_of(&mut app), "Delete Left-Over Folder");
        assert!(text.contains("will be deleted with it"), "{text}");
        app.handle_key(key(KeyCode::Right)).unwrap();
        app.handle_key(key(KeyCode::Right)).unwrap();
        app.handle_key(key(KeyCode::Char(' '))).unwrap();
        let text = dialog_rows(&screen_of(&mut app), "Delete Left-Over Folder");
        assert!(text.contains("is kept."), "{text}");
        assert!(!text.contains("will be deleted with it"), "{text}");
    }

    /// A folder already gone: the row is about its branches, the delete takes
    /// them all with no box to untick, and the dialog says so.
    #[test]
    fn a_gone_folders_row_and_dialog_are_about_its_kept_branches() {
        use dux_core::model::BranchProvenance;
        let mut app = test_app(default_bindings());
        let mut gone = leftover(
            "stuck",
            &["feat", "fix"],
            Some(BranchProvenance::AttachedExisting),
            None,
        );
        gone.folder_present = false;
        open_manager_on_leftovers(&mut app, vec![gone]);
        let screen = screen_of(&mut app);
        let row = screen
            .lines()
            .find(|line| line.contains("stuck"))
            .unwrap_or_else(|| panic!("listed: {screen}"));
        assert!(
            row.contains("folder already removed; branches kept"),
            "{row}"
        );
        assert!(!row.contains("still writing"), "{row}");

        app.activate_manager_selection();
        let screen = screen_of(&mut app);
        assert!(screen.contains("Delete branches…"), "{screen}");
        assert!(!screen.contains("Delete folder"), "{screen}");
        app.handle_key(key(KeyCode::Down)).unwrap();
        app.handle_key(key(KeyCode::Enter)).unwrap();

        let prompt = leftover_confirm(&app);
        assert!(!prompt.has_branch_checkbox(), "nothing to untick");
        assert!(prompt.delete_branches, "the delete IS the branches' delete");
        let screen = screen_of(&mut app);
        let text = dialog_rows(&screen, "Delete Kept Branches");
        assert!(text.contains("Delete the kept branches?"), "{text}");
        assert!(
            text.contains(&text_after_the_chip(
                &dux_core::leftover_folders::delete_dialog_body(
                    "/x",
                    dux_core::leftover_folders::FolderOnDisk::Gone,
                    dux_core::leftover_folders::LeftBy::Agent,
                )
            )),
            "{text}"
        );
        assert!(text.contains("will be deleted, unless"), "{text}");
        assert!(text.contains("existed before the agent"), "{text}");
        assert!(text.contains("Delete branches"), "{text}");
        assert!(!text.contains("Delete folder"), "{text}");
        assert!(!text.contains("Also delete"), "no checkbox: {text}");
    }

    #[test]
    fn a_gone_folder_with_one_branch_says_branch_in_the_singular() {
        let mut app = test_app(default_bindings());
        let mut gone = leftover("stuck", &["feat"], None, None);
        gone.folder_present = false;
        open_manager_on_leftovers(&mut app, vec![gone]);
        assert!(
            screen_of(&mut app).contains("folder already removed; branch kept"),
            "singular row note"
        );
        app.activate_manager_selection();
        assert!(screen_of(&mut app).contains("Delete branch…"));
    }

    /// A sentence's words with every run of spaces as one, which is how it
    /// reads on screen whatever the chips' padding and the wrapping did.
    fn squashed(text: &str) -> String {
        text.split_whitespace().collect::<Vec<_>>().join(" ")
    }

    fn spoken(prose: &dux_core::prose::Prose) -> String {
        squashed(
            &prose
                .segments()
                .iter()
                .map(|segment| match segment {
                    dux_core::prose::ProseSegment::Text(text) => text.as_str(),
                    dux_core::prose::ProseSegment::Name { name, .. } => name.as_str(),
                })
                .collect::<Vec<_>>()
                .join(" "),
        )
    }

    fn undeletable(
        name: &str,
        why: dux_core::leftover_folders::BranchBlock,
    ) -> dux_core::leftover_folders::UndeletableBranch {
        dux_core::leftover_folders::UndeletableBranch {
            name: name.to_string(),
            why,
        }
    }

    /// A gone folder whose one kept branch a delete cannot remove has nothing
    /// to delete: its actions are Copy path alone, saying why the branch is
    /// kept and how to delete it yourself, and its row still names it.
    #[test]
    fn a_gone_folder_whose_branch_cannot_be_deleted_offers_only_copy_path_and_says_why() {
        use dux_core::leftover_folders::BranchBlock;
        let mut app = test_app(default_bindings());
        let mut gone = leftover("stuck", &[], None, None);
        gone.folder_present = false;
        gone.undeletable = vec![undeletable("feat", BranchBlock::Moved)];
        open_manager_on_leftovers(&mut app, vec![gone]);
        let screen = screen_of(&mut app);
        let row = screen
            .lines()
            .find(|line| line.contains("stuck"))
            .unwrap_or_else(|| panic!("listed: {screen}"));
        assert!(row.contains("kept: feat"), "{row}");

        app.activate_manager_selection();
        let PromptState::LeftoverFolderActions(prompt) = &app.prompt else {
            panic!("expected the folder's actions, got {:?}", app.prompt);
        };
        assert_eq!(prompt.actions, vec![LeftoverFolderAction::CopyPath]);
        let text = squashed(&dialog_rows(&screen_of(&mut app), "Left-Over Folder"));
        let sentence = spoken(&dux_core::leftover_folders::kept_branch_sentence(
            "feat",
            &BranchBlock::Moved,
        ));
        assert!(text.contains(&sentence), "{sentence:?} in {text}");
    }

    /// A present folder with one branch a delete can remove and one it
    /// cannot: the box and the fate sentence name only the first, and the
    /// other gets its own kept sentence.
    #[test]
    fn the_delete_dialog_boxes_only_the_deletable_branch_and_says_why_the_other_is_kept() {
        use dux_core::leftover_folders::BranchBlock;
        let mut app = test_app(default_bindings());
        let held = BranchBlock::CheckedOut {
            path: "~/elsewhere".to_string(),
        };
        let mut folder = leftover("stuck", &["free"], None, None);
        folder.undeletable = vec![undeletable("held", held.clone())];
        open_manager_on_leftovers(&mut app, vec![folder]);
        app.activate_manager_selection();
        app.handle_key(key(KeyCode::Down)).unwrap();
        app.handle_key(key(KeyCode::Enter)).unwrap();
        assert!(leftover_confirm(&app).has_branch_checkbox());
        let text = squashed(&dialog_rows(
            &screen_of(&mut app),
            "Delete Left-Over Folder",
        ));
        assert!(text.contains("Also delete the branch free"), "{text}");
        assert!(!text.contains("branches"), "one deletable branch: {text}");
        assert!(
            text.contains("The branch free will be deleted with it"),
            "{text}"
        );
        let sentence = spoken(&dux_core::leftover_folders::kept_branch_sentence(
            "held", &held,
        ));
        assert!(text.contains(&sentence), "{sentence:?} in {text}");
    }

    /// A present folder whose only kept branch cannot be deleted gets no box.
    #[test]
    fn a_folder_with_no_deletable_branch_has_no_box() {
        let mut app = test_app(default_bindings());
        let mut folder = leftover("stuck", &[], None, None);
        folder.undeletable = vec![undeletable(
            "held",
            dux_core::leftover_folders::BranchBlock::NoCommit,
        )];
        open_manager_on_leftovers(&mut app, vec![folder]);
        app.activate_manager_selection();
        app.handle_key(key(KeyCode::Down)).unwrap();
        app.handle_key(key(KeyCode::Enter)).unwrap();
        assert!(!leftover_confirm(&app).has_branch_checkbox());
        let text = squashed(&dialog_rows(
            &screen_of(&mut app),
            "Delete Left-Over Folder",
        ));
        assert!(!text.contains("Also delete"), "{text}");
        assert!(text.contains("The branch held is kept:"), "{text}");
    }

    /// A fresh listing of the manager landing with `leftovers`.
    fn deliver_listing(app: &mut App, leftovers: Vec<dux_core::leftover_folders::LeftoverFolder>) {
        let project_id = app.engine.projects[0].id.clone();
        app.apply_reaction(
            dux_core::engine::EventReaction::ManageableWorktreesArrived {
                project_id,
                result: Ok(Vec::new()),
                leftovers,
                others: Vec::new(),
                status_op_id: None,
            },
        );
    }

    /// The confirmation acts on the row it was opened from: a fresh listing
    /// whose row for that folder differs closes it back onto the refreshed
    /// manager, saying so.
    #[test]
    fn a_relisting_that_changes_the_folders_row_closes_its_confirmation() {
        let mut app = test_app(default_bindings());
        open_leftover_delete(&mut app, &["feat"], None);
        deliver_listing(
            &mut app,
            vec![leftover("stuck", &["feat", "fix"], None, None)],
        );
        let PromptState::ManageWorktrees(prompt) = &app.prompt else {
            panic!("expected the refreshed manager, got {:?}", app.prompt);
        };
        assert_eq!(prompt.leftovers[0].branches, vec!["feat", "fix"]);
        assert!(
            app.status.message().contains("Look again"),
            "got {:?}",
            app.status.message()
        );
    }

    #[test]
    fn a_relisting_with_the_same_row_keeps_the_confirmation_open() {
        let mut app = test_app(default_bindings());
        open_leftover_delete(&mut app, &["feat"], None);
        deliver_listing(&mut app, vec![leftover("stuck", &["feat"], None, None)]);
        assert!(
            matches!(app.prompt, PromptState::ConfirmDeleteLeftoverFolder(_)),
            "got {:?}",
            app.prompt
        );
    }

    #[test]
    fn a_relisting_without_the_folder_closes_its_actions() {
        let mut app = test_app(default_bindings());
        open_manager_on_leftovers(&mut app, vec![leftover("stuck", &["feat"], None, None)]);
        app.activate_manager_selection();
        deliver_listing(&mut app, Vec::new());
        let PromptState::ManageWorktrees(prompt) = &app.prompt else {
            panic!("expected the refreshed manager, got {:?}", app.prompt);
        };
        assert!(prompt.leftovers.is_empty(), "{:?}", prompt.leftovers);
    }

    #[test]
    fn a_busy_folders_actions_say_the_shared_in_use_sentence() {
        let mut app = test_app(default_bindings());
        open_manager_on_leftovers(
            &mut app,
            vec![leftover("stuck", &[], None, Some("a terminal open in it"))],
        );
        app.activate_manager_selection();
        let screen = screen_of(&mut app);
        assert!(
            screen.contains(&dux_core::leftover_folders::in_use_sentence(
                "a terminal open in it"
            )),
            "{screen}"
        );
    }

    /// The whole journey against a real repository: a worktree whose folder
    /// git cannot empty (a read-only subdirectory holding a file) is removed
    /// from the manager, which leaves the folder and keeps its branch; the
    /// relisted manager shows it, and its Delete folder takes the folder and
    /// the ticked branch.
    #[test]
    fn deleting_a_left_over_folder_from_the_manager_takes_it_and_its_branch() {
        use std::os::unix::fs::PermissionsExt;
        // Root ignores the read-only mode, so git would empty the folder.
        if std::process::Command::new("id")
            .arg("-u")
            .output()
            .is_ok_and(|out| String::from_utf8_lossy(&out.stdout).trim() == "0")
        {
            return;
        }
        let (mut app, repo, worktree) =
            app_with_a_real_worktree(dux_core::worktree_manager::BranchRemoval::Delete);
        let locked = worktree.join("locked");
        std::fs::create_dir(&locked).unwrap();
        std::fs::write(locked.join("held.txt"), "x").unwrap();
        std::fs::set_permissions(&locked, std::fs::Permissions::from_mode(0o555)).unwrap();

        app.resolve_confirm_delete_worktree(ConfirmAnswer::Confirm);
        let message = wait_for_status(&mut app, "Something kept writing");
        // Restore the mode whatever happens next, so the fixture can be cleaned.
        std::fs::set_permissions(&locked, std::fs::Permissions::from_mode(0o755)).unwrap();
        assert!(message.contains("Something kept writing"), "{message}");
        assert!(worktree.exists(), "git could not empty the folder");
        assert!(branch_exists(&repo, "free"), "the branch is kept with it");

        let project = app.engine.projects[0].clone();
        app.begin_manage_worktrees_for_project(project, None);
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(10);
        while !matches!(&app.prompt, PromptState::ManageWorktrees(p) if !p.loading)
            && std::time::Instant::now() < deadline
        {
            app.drain_events();
            std::thread::sleep(std::time::Duration::from_millis(10));
        }
        let PromptState::ManageWorktrees(prompt) = &app.prompt else {
            panic!("the manager must be open, got {:?}", app.prompt);
        };
        assert_eq!(prompt.leftovers.len(), 1, "{:?}", prompt.leftovers);
        assert_eq!(prompt.leftovers[0].branches, vec!["free".to_string()]);
        assert_eq!(prompt.selected, Some(ManagerSelection::Leftover(0)));

        app.handle_key(key(KeyCode::Enter)).unwrap();
        app.handle_key(key(KeyCode::Down)).unwrap();
        app.handle_key(key(KeyCode::Enter)).unwrap();
        assert!(leftover_confirm(&app).delete_branches);
        app.handle_key(key(KeyCode::Right)).unwrap();
        app.handle_key(key(KeyCode::Enter)).unwrap();
        assert!(matches!(app.prompt, PromptState::None), "{:?}", app.prompt);
        let message = wait_for_status(&mut app, "Deleted the left-over folder");
        assert!(message.contains("and its branch"), "{message}");
        assert!(!worktree.exists(), "the folder is gone");
        assert!(!branch_exists(&repo, "free"), "the ticked branch is gone");
    }

    #[test]
    fn the_checkbox_label_names_the_branch() {
        assert_eq!(
            crate::app::render::delete_worktree_checkbox_label(Some("feature-x")),
            "Also delete the branch feature-x"
        );
    }

    #[test]
    fn worktree_removal_error_final_avoids_double_path_and_capital_after_colon() {
        use dux_core::engine::Final;
        use dux_core::worktree_manager::RemovalError;
        let text_of = |f: Final| match f {
            Final::Message { text, .. } => text,
            Final::Clear => panic!("expected Final::Message"),
        };
        let path = "/tmp/wt/stuck";
        let in_the_way = worktree_removal_error_final(
            path,
            &RemovalError::InTheWay(
                dux_core::prose::Prose::new()
                    .text("The worktree at ")
                    .name(path)
                    .text(" was kept: a git change is running. Try again once it has finished."),
            ),
        );
        let in_the_way_msg = text_of(in_the_way);
        assert_eq!(in_the_way_msg.matches(path).count(), 1, "{in_the_way_msg}");
        assert!(!in_the_way_msg.contains(": The "), "{in_the_way_msg}");

        let leftover = dux_core::git::LeftoverWorktreeFolder {
            path: std::path::PathBuf::from(path),
            leftovers: vec!["lock".into()],
            more: 0,
            git_error: "dir not empty".into(),
            kept_branches: Vec::new(),
            gone_branches: Vec::new(),
            unchecked_branches: Vec::new(),
            in_manager: true,
        };
        let leftover_final = worktree_removal_error_final(
            path,
            &RemovalError::LeftoverFolder(Box::new(leftover.clone())),
        );
        assert_eq!(
            text_of(leftover_final),
            dux_core::worktree_manager::leftover_folder_prose(&leftover).plain()
        );

        let failed = worktree_removal_error_final(path, &RemovalError::Failed("fatal: bad".into()));
        let failed_msg = text_of(failed);
        assert_eq!(failed_msg.matches(path).count(), 1, "{failed_msg}");
        assert!(!failed_msg.contains("fatal: bad"), "{failed_msg}");
    }

    #[test]
    fn worktree_manager_busy_refusal_shows_occupant_and_folder_as_chips() {
        use dux_core::engine::Final;
        use dux_core::prose::ProseSegment;
        use dux_core::worktree_manager::{BranchRemoval, RemovalAdmission};

        let mut app = test_app(default_bindings());
        let project = app.engine.projects[0].clone();
        let worktree = app
            .engine
            .paths
            .worktrees_root
            .join(&project.name)
            .join("wt-1");
        std::fs::create_dir_all(&worktree).unwrap();
        let mut inner = project.clone();
        inner.id = "p-inner".into();
        inner.name = "inner".into();
        inner.path = worktree.to_string_lossy().into_owned();
        app.engine.projects.push(inner);

        let Some(RemovalAdmission::Refused(outcome)) = app.engine.admit_manager_removal(
            &project.id,
            &worktree,
            dux_core::worktree_manager::RemovalAsked::Duxs(BranchRemoval::Keep),
        ) else {
            panic!("occupied worktree must be refused");
        };
        let path_str = worktree.to_string_lossy().into_owned();
        let short = dux_core::home_path::shorten_home(&worktree);
        let Final::Message { segments, .. } = worktree_removal_final(&path_str, &outcome) else {
            panic!("expected Final::Message");
        };
        let segments = segments.expect("TUI worktree manager refusal must carry prose segments");
        assert!(
            segments.contains(&ProseSegment::Name {
                name: short,
                quoted: false,
            }),
            "folder must be a chip segment: {segments:?}"
        );
        assert!(
            segments.contains(&ProseSegment::Name {
                name: "inner".into(),
                quoted: true,
            }),
            "occupant name must be a chip segment: {segments:?}"
        );

        let Some(dux_core::leftover_folders::LeftoverAdmission::Refused(leftover_outcome)) = app
            .engine
            .admit_leftover_removal(&project.id, &worktree, Vec::new())
        else {
            panic!("occupied leftover folder must be refused");
        };
        let Final::Message {
            segments: leftover_segments,
            ..
        } = leftover_removal_final(&path_str, &leftover_outcome)
        else {
            panic!("expected Final::Message");
        };
        let leftover_segments =
            leftover_segments.expect("TUI leftover refusal must carry prose segments");
        assert!(
            leftover_segments.contains(&ProseSegment::Name {
                name: dux_core::home_path::shorten_home(&worktree),
                quoted: false,
            }) && leftover_segments.contains(&ProseSegment::Name {
                name: "inner".into(),
                quoted: true,
            }),
            "TUI leftover refusal must keep folder and occupant as chips: {leftover_segments:?}"
        );
    }

    #[test]
    fn tui_worktree_manager_refusals_use_tui_actions_keep_managed_note_and_shorten_every_path() {
        use dux_core::engine::{Final, KeptReason};
        use dux_core::leftover_folders::LeftoverRemovalOutcome;
        use dux_core::prose::{Prose, ProseSegment};
        use dux_core::worktree_manager::{RemovalError, RemovalOutcome};

        let home = std::env::var("HOME").expect("HOME set on unix");
        let raw_path = format!("{home}/wt-demo/feat");
        let short = dux_core::home_path::shorten_home(std::path::Path::new(&raw_path));
        assert_ne!(short, raw_path, "test needs a path shorten_home shortens");

        let inspect = |final_msg: Final| -> (String, Vec<ProseSegment>) {
            let Final::Message { text, segments, .. } = final_msg else {
                panic!("expected Final::Message");
            };
            (
                text,
                segments.expect("TUI worktree manager refusal must carry prose segments"),
            )
        };

        let assert_short_chip = |label: &str, segs: &[ProseSegment]| {
            assert!(
                segs.contains(&ProseSegment::Name {
                    name: short.clone(),
                    quoted: false,
                }),
                "{label} must chip the shortened path: {segs:?}"
            );
        };

        let (not_managed_msg, not_managed_segs) = inspect(worktree_removal_final(
            &raw_path,
            &RemovalOutcome::NotManaged,
        ));
        assert_eq!(
            not_managed_msg,
            format!(
                "Nothing was removed: {short} is not a managed worktree of this project. Reopen \
                 the worktree manager to see the current list."
            )
        );
        assert_short_chip("NotManaged", &not_managed_segs);

        let (attached_msg, attached_segs) =
            inspect(worktree_removal_final(&raw_path, &RemovalOutcome::Attached));
        assert_eq!(
            attached_msg,
            format!(
                "An agent is working in {short}, or one is being created on it. Delete that \
                 agent first (deleting a standalone agent leaves its folder in place). Deleting \
                 a managed agent removes its worktree with it."
            )
        );
        assert_short_chip("Attached", &attached_segs);

        let (_, being_removed_segs) = inspect(worktree_removal_final(
            &raw_path,
            &RemovalOutcome::BeingRemoved,
        ));
        assert_short_chip("BeingRemoved", &being_removed_segs);
        assert_eq!(
            being_removed_segs,
            dux_core::worktree_manager::outcome_refusal_prose(
                &short,
                &RemovalOutcome::BeingRemoved
            )
            .expect("BeingRemoved is a refusal")
            .into_segments()
        );

        for (label, final_msg) in [
            (
                "Busy",
                worktree_removal_final(
                    &raw_path,
                    &RemovalOutcome::Busy {
                        reason: KeptReason::NeedsInstruction(Prose::from("a terminal open in it")),
                    },
                ),
            ),
            (
                "Failed",
                worktree_removal_error_final(
                    &raw_path,
                    &RemovalError::Failed("fatal: locked".into()),
                ),
            ),
        ] {
            let (_, segs) = inspect(final_msg);
            assert_short_chip(label, &segs);
        }

        let (not_leftover_msg, not_leftover_segs) = inspect(leftover_removal_final(
            &raw_path,
            &LeftoverRemovalOutcome::NotLeftover,
        ));
        assert!(
            !not_leftover_msg.to_ascii_lowercase().contains("refresh")
                && not_leftover_msg.contains("Reopen the worktree manager"),
            "NotLeftover must tell the person to reopen, not refresh: {not_leftover_msg}"
        );
        assert_short_chip("NotLeftover", &not_leftover_segs);
    }

    /// The path a left-over folder's note names reaches the status line as a
    /// chip, whether its row changed or it is gone from the listing.
    #[test]
    fn a_left_over_folder_note_draws_its_path_as_a_chip() {
        for (leftovers, cases) in [
            (
                vec![leftover(
                    "stuck",
                    &[],
                    Some(dux_core::model::BranchProvenance::CreatedByDux),
                    None,
                )],
                "changed",
            ),
            (Vec::new(), "gone"),
        ] {
            let mut app = test_app(default_bindings());
            open_manager_on_leftovers(&mut app, vec![leftover("stuck", &[], None, None)]);
            app.activate_manager_selection();
            let project_id = app.engine.projects[0].id.clone();
            let note = app
                .refresh_open_leftover_prompt(&project_id, Vec::new(), Vec::new(), leftovers)
                .expect("the note that closed the prompt");
            app.set_info(note);
            let (_, _, status_text) = app
                .status
                .most_recent_tui_status()
                .expect("the note's status");
            let prose = status_text
                .prose()
                .unwrap_or_else(|| panic!("{cases}: flattened status {:?}", status_text.message()));
            let expected = "/tmp/worktrees/demo/stuck";
            assert!(
                prose.segments().iter().any(|segment| matches!(
                    segment,
                    dux_core::prose::ProseSegment::Name { name, .. } if name.as_str() == expected
                )),
                "{cases}: expected {expected:?} as a chip in {:?}",
                prose.segments()
            );
        }
    }

    /// A worktree manager opened on a project whose path is gone names that
    /// path as a chip.
    #[test]
    fn a_missing_project_path_draws_the_path_as_a_chip() {
        let mut app = test_app(default_bindings());
        let mut project = app.engine.projects[0].clone();
        project.path_missing = true;
        let path = project.path.clone();
        app.begin_manage_worktrees_for_project(project, None);
        let (_, _, status_text) = app
            .status
            .most_recent_tui_status()
            .expect("the refusal status");
        let prose = status_text
            .prose()
            .unwrap_or_else(|| panic!("flattened status {:?}", status_text.message()));
        assert!(
            prose.segments().iter().any(|segment| matches!(
                segment,
                dux_core::prose::ProseSegment::Name { name, .. } if name.as_str() == path
            )),
            "expected {path:?} as a chip in {:?}",
            prose.segments()
        );
    }

    /// Confirming the editor picker must take its instruction off the line in the
    /// same act, not a frame later when the run loop's backstop notices. The
    /// outcome of the very thing the instruction was describing is what goes
    /// there next, and on a queued line it would otherwise wait behind it.
    #[test]
    fn confirming_the_editor_picker_puts_its_outcome_on_the_line_at_once() {
        // Deliberately the SUCCESS path, with a harmless real binary standing in
        // for an editor. A failure would prove nothing here: an error pre-empts
        // and drops the waiting infos, so it would take the instruction off the
        // line whether or not this path clears it. Only a success queues, and a
        // success is where the user would have read "Choose an editor" for six
        // seconds after already choosing one.
        let dir = tempfile::tempdir().expect("tempdir");
        let mut app = test_app(default_bindings());
        app.prompt = PromptState::PickEditor {
            session_label: "agent-branch".to_string(),
            worktree_path: dir.path().to_string_lossy().to_string(),
            editors: vec![dux_core::editor::DetectedEditor {
                kind: dux_core::editor::EditorKind::VsCode,
                label: "Visual Studio Code",
                config_key: "vscode",
                command: "true".to_string(),
            }],
            selected: 0,
        };
        app.set_prompt_hint("Choose an editor and press Enter to open the selected worktree.");
        assert!(app.status.message().contains("Choose an editor"));

        app.open_selected_pick_editor();

        assert!(matches!(app.prompt, PromptState::None), "the picker closes");
        let message = app.status.message();
        assert!(
            message.contains("Opened agent"),
            "the outcome is on the line with no tick in between: {message}"
        );
    }

    #[test]
    fn external_worktree_default_name_overrides_randomized_default() {
        let mut app = test_app(default_bindings());
        app.engine
            .config
            .defaults
            .enable_randomized_pet_name_by_default = true;
        let project = app.engine.projects[0].clone();
        let worktree_path = PathBuf::from("/tmp/external-checkout");
        app.prompt = PromptState::PickProjectWorktree(PickProjectWorktreePrompt {
            project,
            entries: vec![ProjectWorktreeEntry {
                path: worktree_path,
                branch_name: "feature".to_string(),
                branch: Some("feature".to_string()),
                made_by: dux_core::worker::WorktreeMaker::Person,
                checkout: None,
                holder: None,
                folder: dux_core::worker::WorktreeFolder::OutsideDuxFolder,
                made_for_other: None,
                folder_gone: false,
                locked: false,
            }],
            loading: false,
            selected: Some(0),
            error: None,
        });

        app.open_selected_project_worktree_agent_prompt();

        match &app.prompt {
            PromptState::NameNewAgent {
                input,
                randomize_name,
                randomized_name,
                ..
            } => {
                assert_eq!(input.text, "external-checkout");
                assert!(!*randomize_name);
                assert!(randomized_name.is_none());
            }
            other => panic!("expected NameNewAgent prompt, got {other:?}"),
        }
    }

    #[test]
    fn managed_worktree_default_name_overrides_randomized_default() {
        let mut app = test_app(default_bindings());
        app.engine
            .config
            .defaults
            .enable_randomized_pet_name_by_default = true;
        let project = app.engine.projects[0].clone();
        let worktree_path = app
            .engine
            .paths
            .worktrees_root
            .join("demo")
            .join("managed-name");
        app.prompt = PromptState::PickProjectWorktree(PickProjectWorktreePrompt {
            project,
            entries: vec![ProjectWorktreeEntry {
                path: worktree_path,
                branch_name: "feature/other-name".to_string(),
                branch: Some("feature/other-name".to_string()),
                made_by: dux_core::worker::WorktreeMaker::Dux,
                checkout: None,
                holder: None,
                folder: dux_core::worker::WorktreeFolder::ProjectFolder,
                made_for_other: None,
                folder_gone: false,
                locked: false,
            }],
            loading: false,
            selected: Some(0),
            error: None,
        });

        app.open_selected_project_worktree_agent_prompt();

        match &app.prompt {
            PromptState::NameNewAgent {
                input,
                randomize_name,
                randomized_name,
                ..
            } => {
                assert_eq!(input.text, "managed-name");
                assert!(!*randomize_name);
                assert!(randomized_name.is_none());
            }
            other => panic!("expected NameNewAgent prompt, got {other:?}"),
        }
    }

    #[test]
    fn mouse_click_pick_editor_row_selects_then_double_click_opens_editor() {
        let mut app = test_app(default_bindings());
        std::fs::create_dir_all(
            app.engine.sessions[0]
                .managed_worktree()
                .expect("managed test session"),
        )
        .expect("worktree");
        app.prompt = PromptState::PickEditor {
            session_label: "agent-branch".to_string(),
            worktree_path: app.engine.sessions[0]
                .managed_worktree()
                .expect("managed test session")
                .to_string(),
            editors: vec![DetectedEditor {
                kind: EditorKind::VsCode,
                label: "VS Code",
                config_key: "vscode",
                command: "true".to_string(),
            }],
            selected: 0,
        };
        install_pick_editor_overlay(&mut app, 1);

        app.handle_mouse(mouse(MouseEventKind::Down(MouseButton::Left), 20, 8));
        assert!(matches!(
            app.prompt,
            PromptState::PickEditor { selected: 0, .. }
        ));

        app.handle_mouse(mouse(MouseEventKind::Down(MouseButton::Left), 20, 8));
        assert!(matches!(app.prompt, PromptState::None));
        assert!(app.status.text().contains("Opened agent"));
    }

    /// A worktree with a detached HEAD is refused with the engine's own
    /// sentence, so no agent is named after the list's "detached <sha>" label.
    #[test]
    fn selecting_a_detached_worktree_is_refused_with_the_engines_sentence() {
        let mut app = test_app(default_bindings());
        let project = app.engine.projects[0].clone();
        let worktree_path = app
            .engine
            .paths
            .worktrees_root
            .join("demo")
            .join("detached");
        app.prompt = PromptState::PickProjectWorktree(PickProjectWorktreePrompt {
            project,
            entries: vec![ProjectWorktreeEntry {
                path: worktree_path.clone(),
                branch_name: "detached 1234abc".to_string(),
                branch: None,
                made_by: dux_core::worker::WorktreeMaker::Dux,
                checkout: None,
                holder: None,
                folder: dux_core::worker::WorktreeFolder::ProjectFolder,
                made_for_other: None,
                folder_gone: false,
                locked: false,
            }],
            loading: false,
            selected: Some(0),
            error: None,
        });

        app.open_selected_project_worktree_agent_prompt();

        assert_eq!(app.status.tone(), crate::statusline::StatusTone::Error);
        assert_eq!(
            app.status.text(),
            dux_core::route_checks::no_branch_checked_out_prose(&worktree_path.to_string_lossy())
                .plain()
        );
        let (_, _, refusal) = app
            .status
            .most_recent_tui_status()
            .expect("the refusal status");
        let segments = refusal
            .segments()
            .expect("the refusal must keep the engine's prose");
        assert!(
            segments.contains(&dux_core::prose::ProseSegment::Name {
                name: worktree_path.to_string_lossy().into_owned(),
                quoted: false,
            }),
            "the worktree must be drawn as a name chip: {segments:?}"
        );
        assert!(
            matches!(app.prompt, PromptState::PickProjectWorktree(_)),
            "the picker stays open, with no agent named after the stand-in"
        );
    }

    #[test]
    fn selecting_external_worktree_opens_name_prompt_to_run_in_it() {
        let mut app = test_app(default_bindings());
        let project = app.engine.projects[0].clone();
        let worktree_path = PathBuf::from("/tmp/external-checkout");
        app.prompt = PromptState::PickProjectWorktree(PickProjectWorktreePrompt {
            project,
            entries: vec![ProjectWorktreeEntry {
                path: worktree_path.clone(),
                branch_name: "feature".to_string(),
                branch: Some("feature".to_string()),
                made_by: dux_core::worker::WorktreeMaker::Person,
                checkout: None,
                holder: None,
                folder: dux_core::worker::WorktreeFolder::OutsideDuxFolder,
                made_for_other: None,
                folder_gone: false,
                locked: false,
            }],
            loading: false,
            selected: Some(0),
            error: None,
        });

        app.open_selected_project_worktree_agent_prompt();

        match &app.prompt {
            PromptState::NameNewAgent { request, input, .. } => match request {
                CreateAgentRequest::ExternalWorktree {
                    worktree_path: requested,
                    branch_name,
                    ..
                } => {
                    assert_eq!(requested, &worktree_path);
                    assert_eq!(branch_name, "feature");
                    assert_eq!(input.text, "external-checkout");
                }
                other => panic!("expected ExternalWorktree request, got {other:?}"),
            },
            other => panic!("expected NameNewAgent prompt, got {other:?}"),
        }
    }

    #[test]
    fn selecting_managed_orphan_worktree_opens_name_prompt() {
        let mut app = test_app(default_bindings());
        let project = app.engine.projects[0].clone();
        let worktree_path = app.engine.paths.worktrees_root.join("demo").join("orphan");
        app.prompt = PromptState::PickProjectWorktree(PickProjectWorktreePrompt {
            project,
            entries: vec![ProjectWorktreeEntry {
                path: worktree_path.clone(),
                branch_name: "orphan".to_string(),
                branch: Some("orphan".to_string()),
                made_by: dux_core::worker::WorktreeMaker::Dux,
                checkout: None,
                holder: None,
                folder: dux_core::worker::WorktreeFolder::ProjectFolder,
                made_for_other: None,
                folder_gone: false,
                locked: false,
            }],
            loading: false,
            selected: Some(0),
            error: None,
        });

        app.open_selected_project_worktree_agent_prompt();

        match &app.prompt {
            PromptState::NameNewAgent { request, input, .. } => match request {
                CreateAgentRequest::ExistingManagedWorktree {
                    project,
                    worktree_path: selected_path,
                    branch_name,
                    ..
                } => {
                    assert_eq!(project.id, app.engine.projects[0].id);
                    assert_eq!(selected_path, &worktree_path);
                    assert_eq!(branch_name, "orphan");
                    assert_eq!(input.text, "orphan");
                }
                other => panic!("expected ExistingManagedWorktree request, got {other:?}"),
            },
            other => panic!("expected NameNewAgent prompt, got {other:?}"),
        }
    }
    #[test]
    fn disabled_project_worktree_entries_cannot_be_selected_or_confirmed() {
        let mut app = test_app(default_bindings());
        let project = app.engine.projects[0].clone();
        app.prompt = PromptState::PickProjectWorktree(PickProjectWorktreePrompt {
            project,
            entries: vec![ProjectWorktreeEntry {
                path: PathBuf::from("/tmp/has-agent"),
                branch_name: "main".to_string(),
                branch: Some("main".to_string()),
                made_by: dux_core::worker::WorktreeMaker::Dux,
                checkout: None,
                holder: Some(dux_core::worker::WorktreeHolder {
                    session_id: "session-1".to_string(),
                    name: "session-1".to_string(),
                }),
                folder: dux_core::worker::WorktreeFolder::ProjectFolder,
                made_for_other: None,
                folder_gone: false,
                locked: false,
            }],
            loading: false,
            selected: None,
            error: None,
        });

        app.handle_key(KeyEvent::new(KeyCode::Down, KeyModifiers::NONE))
            .unwrap();
        app.handle_key(KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE))
            .unwrap();

        assert!(matches!(
            app.prompt,
            PromptState::PickProjectWorktree(PickProjectWorktreePrompt { selected: None, .. })
        ));
    }

    /// A double-click is a click plus a confirm, and the click half already
    /// refuses a row an agent holds. The confirm half has to refuse it too:
    /// otherwise the second click opens a destructive confirmation for
    /// whatever was selected BEFORE, which is a different worktree entirely
    /// and one the user never pointed at.
    #[test]
    fn mouse_double_click_on_a_held_worktree_row_confirms_nothing() {
        let mut app = test_app(default_bindings());
        let project = app.engine.projects[0].clone();
        let entry = |name: &str, agent: Option<&str>| dux_core::worktree_manager::ManagedWorktree {
            path: PathBuf::from(format!("/tmp/worktrees/demo/{name}")),
            label: name.to_string(),
            branch: Some(name.to_string()),
            maker: dux_core::worktree_manager::ManagerMaker::Dux,
            dirty: dux_core::worktree_manager::DirtyState::Clean,
            attached_session_id: agent.map(str::to_string),
            being_removed: false,
            place: dux_core::worktree_manager::ManagerPlace::ProjectFolder,
            busy: None,
        };
        let entries = vec![entry("free", None), entry("held", Some("session-1"))];
        let rows = crate::app::manage_worktree_visual_rows(
            &entries,
            &[],
            &[],
            crate::app::Listing::Loaded,
            None,
        );
        let held_row = rows
            .iter()
            .position(|r| matches!(r, crate::app::ManageWorktreeVisualRow::Entry(1)))
            .expect("a held worktree is listed, not hidden");
        app.prompt = PromptState::ManageWorktrees(crate::app::ManageWorktreesPrompt {
            return_to: None,
            project,
            entries,
            others: Vec::new(),
            leftovers: Vec::new(),
            loading: false,
            selected: Some(crate::app::ManagerSelection::Worktree(0)),
            error: None,
        });
        app.overlay_layout.active = OverlayMouseLayout::ManageWorktrees {
            list: Rect::new(10, 5, 60, 12),
            items: rows.len(),
            offset: 0,
        };

        let y = 5 + usize_to_u16_wrapping(held_row);
        app.handle_mouse(mouse(MouseEventKind::Down(MouseButton::Left), 20, y));
        app.handle_mouse(mouse(MouseEventKind::Down(MouseButton::Left), 20, y));

        match &app.prompt {
            PromptState::ManageWorktrees(prompt) => assert_eq!(
                prompt.selected,
                Some(crate::app::ManagerSelection::Worktree(0)),
                "the free row stays selected and nothing was confirmed"
            ),
            other => panic!("no confirmation may open from a held row, got {other:?}"),
        }
    }

    /// The worktree manager of a project git cannot list, because it asks for a
    /// long extension git does not know: git's words reach the status tidied and cut.
    #[test]
    fn a_worktree_listing_git_refuses_is_told_tidied_and_cut() {
        let dir = tempfile::tempdir().expect("tempdir");
        let extension = "y".repeat(dux_core::command_output::STATUS_OUTPUT_CHARS * 2);
        for args in [
            vec!["init", "-q", "-b", "main"],
            vec!["config", "core.repositoryformatversion", "1"],
            vec!["config", &format!("extensions.{extension}"), "true"],
        ] {
            let out = dux_core::test_git::fixture_git()
                .args(&args)
                .current_dir(dir.path())
                .output()
                .expect("git runs");
            assert!(out.status.success(), "git {args:?}");
        }
        let mut app = test_app(default_bindings());
        let mut project = app.engine.projects[0].clone();
        project.path = dir.path().to_string_lossy().into_owned();
        let error = dux_core::worktree_manager::list_manageable_worktrees(
            &project,
            &app.engine.paths,
            &[],
            app.engine.worktree_ops(),
        )
        .expect_err("git cannot list the worktrees");
        app.begin_manage_worktrees_for_project(project, None);
        let op_id = app
            .pending_worktree_ops
            .keys()
            .next()
            .cloned()
            .expect("the listing op is registered");
        let op = app.pending_worktree_ops.remove(&op_id).expect("registered");

        app.apply_reaction(
            op.resolve(&WorktreesFinalOutcome::Failed(error))
                .into_reaction(),
        );

        let held = app.status.snapshot();
        let shown = held
            .iter()
            .find(|status| status.message.contains("Failed to list worktrees"))
            .expect("the failure is shown");
        assert!(!shown.message.contains("fatal:"), "{}", shown.message);
        assert!(
            shown.message.ends_with("(the full output is in dux.log)"),
            "{}",
            shown.message
        );
    }

    #[test]
    fn a_failed_worktree_listing_names_the_project_as_a_chip() {
        let mut app = test_app(default_bindings());
        let project = app.engine.projects[0].clone();
        app.begin_manage_worktrees_for_project(project.clone(), None);
        let op_id = app
            .pending_worktree_ops
            .keys()
            .next()
            .cloned()
            .expect("the listing op is registered");
        let op = app.pending_worktree_ops.remove(&op_id).expect("registered");
        app.apply_reaction(
            op.resolve(&WorktreesFinalOutcome::Failed("no git".to_string()))
                .into_reaction(),
        );
        assert_eq!(
            crate::app::test_support::chips_of_status_saying(&app, "Failed to list worktrees"),
            [project.name]
        );
    }
}
