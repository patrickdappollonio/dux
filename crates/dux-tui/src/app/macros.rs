//! The macro bar, macro editor, configure modal and macro validation.

use super::components::FocusStep;
use super::modal::focus_move_step;
use super::pty_ownership::{PtyDriver, PtyWrite};
use super::text_input::TextInput;
use super::{
    App, ConfigureFieldFocus, ConfirmAnswer, ConfirmFocus, FieldEngagement, InputTarget,
    MacroBarState, MacroEditFocus, MacroEditState, MouseClickTarget, PendingMacroDelete,
    PromptState,
};
use crate::config::MacroSurface;
use crate::keybindings::{Action, BindingScope, text_field_owns_key};
use anyhow::Result;
use crossterm::event::{KeyCode, KeyEvent, MouseEvent};
use dux_core::engine::WaitedSave;

/// The full-text field of whichever `Configure*` modal is open, read-only.
pub(super) fn configure_project_text_input(prompt: &PromptState) -> Option<&TextInput> {
    match prompt {
        PromptState::ConfigureStartupCommand { input, .. }
        | PromptState::ConfigureProjectEnv { input, .. }
        | PromptState::ConfigureGlobalEnv { input, .. } => Some(input),
        _ => None,
    }
}

/// Which control has focus in whichever `Configure*` modal is open.
pub(super) fn configure_focus(prompt: &PromptState) -> Option<ConfigureFieldFocus> {
    match prompt {
        PromptState::ConfigureStartupCommand { focus, .. }
        | PromptState::ConfigureProjectEnv { focus, .. }
        | PromptState::ConfigureGlobalEnv { focus, .. } => Some(*focus),
        _ => None,
    }
}

/// Point focus at a configure modal's control; focusing anything but the field
/// leaves edit mode, so a focused button never sits behind a swallowing field.
fn set_configure_focus(prompt: &mut PromptState, next: ConfigureFieldFocus) {
    match prompt {
        PromptState::ConfigureStartupCommand { focus, .. }
        | PromptState::ConfigureProjectEnv { focus, .. }
        | PromptState::ConfigureGlobalEnv { focus, .. } => *focus = next,
        _ => {}
    }
}

pub(super) fn configure_project_text_input_mut(prompt: &mut PromptState) -> Option<&mut TextInput> {
    match prompt {
        PromptState::ConfigureStartupCommand { input, .. }
        | PromptState::ConfigureProjectEnv { input, .. }
        | PromptState::ConfigureGlobalEnv { input, .. } => Some(input),
        _ => None,
    }
}

impl App {
    /// Say a macro was not sent because another device drives this terminal,
    /// naming it when it gave dux a name, with the key that takes the row back.
    fn warn_macro_not_sent_elsewhere(&mut self, name: &str, device: Option<String>) {
        let device =
            device.unwrap_or_else(|| crate::app::pty_ownership::UNNAMED_DEVICE.to_string());
        self.set_warning(dux_core::status_text![
            "Did not send macro ",
            q(name),
            format!(": {device} is driving this terminal, so keystrokes from here are not reaching it. Press Take over on the card covering it first.")
        ]);
    }

    /// Say a macro was not sent because nobody drives this terminal yet, with
    /// the key that takes the row.
    fn warn_macro_not_sent_free(&mut self, name: &str) {
        self.set_warning(dux_core::status_text![
            "Did not send macro ",
            q(name),
            ": nothing is driving this terminal yet, so keystrokes from here are not \
             reaching it. Press Take over on the card covering it first."
        ]);
    }

    pub(super) fn handle_macro_bar_key(&mut self, key: KeyEvent) -> bool {
        match key.code {
            KeyCode::Esc => {
                // The palette and macro bar are the deliberate exception to the
                // filterable-modal Escape ladder: their search cannot be turned off,
                // so one press closes them.
                self.close_macro_bar();
            }
            KeyCode::Enter => {
                let (query, selected) = if let Some(bar) = &self.macro_bar {
                    (bar.input.text.clone(), bar.selected)
                } else {
                    return false;
                };
                let filtered = self.filtered_macros(&query);
                if let Some((name, payload)) = filtered.get(selected).map(|(name, text)| {
                    (
                        name.to_string(),
                        dux_core::macros::macro_payload_bytes(text),
                    )
                }) {
                    // A macro is a write like any other, so it goes through the
                    // ownership gate; a refusal must say what happened, not claim it sent.
                    match self.focused_pty_takeover_card() {
                        Some(crate::app::pty_ownership::PtyTakeoverCard::Elsewhere { device }) => {
                            self.warn_macro_not_sent_elsewhere(&name, device);
                        }
                        // Nobody is driving it, so nothing was taken away, but the
                        // macro still went nowhere; claiming it was sent would be a lie.
                        Some(crate::app::pty_ownership::PtyTakeoverCard::Free) => {
                            self.warn_macro_not_sent_free(&name);
                        }
                        None => match self.write_into_focused_pty_as(&payload) {
                            PtyWrite::Queued => {
                                self.set_info(dux_core::status_text!["Sent macro ", q(&name), "."]);
                            }
                            // The write went nowhere, so claiming it was sent
                            // would be a lie; say which way it failed and what
                            // to do next.
                            PtyWrite::Dropped => self.set_warning(dux_core::status_text![
                                "Did not send macro ",
                                q(&name),
                                ": the terminal's write queue is full, so dux dropped it. Wait \
                                 for the program to read what is queued, then send the macro again."
                            ]),
                            PtyWrite::Refused => {
                                // A take-over can land between the card read
                                // above and this write, and the card's pass-long
                                // answer still says this surface drives the row;
                                // the registry is the live answer. With nothing
                                // serving there is no registry, and `pty_driver`
                                // answers `Free` for every row.
                                let driver = self
                                    .selected_terminal_surface_id()
                                    .filter(|_| self.pty_ownership().is_some())
                                    .map(|pty_id| self.pty_driver(&pty_id));
                                match driver {
                                    Some(PtyDriver::Elsewhere { device }) => {
                                        self.warn_macro_not_sent_elsewhere(&name, device);
                                    }
                                    Some(PtyDriver::Free) => self.warn_macro_not_sent_free(&name),
                                    _ => self.set_warning(dux_core::status_text![
                                        "Did not send macro ",
                                        q(&name),
                                        ": nothing is running in this terminal to receive it. \
                                         Start it, then send the macro again."
                                    ]),
                                }
                            }
                        },
                    }
                }
                self.close_macro_bar();
            }
            KeyCode::Up => {
                if let Some(bar) = &mut self.macro_bar {
                    bar.selected = bar.selected.saturating_sub(1);
                }
            }
            KeyCode::Down => {
                let count = if let Some(bar) = &self.macro_bar {
                    let query = bar.input.text.clone();
                    self.filtered_macros(&query).len()
                } else {
                    0
                };
                if let Some(bar) = &mut self.macro_bar {
                    bar.selected = (bar.selected + 1).min(count.saturating_sub(1));
                }
            }
            KeyCode::Tab => {
                if let Some(bar) = &self.macro_bar {
                    let query = bar.input.text.clone();
                    let selected = bar.selected;
                    let filtered = self.filtered_macros(&query);
                    if let Some(&(name, _)) = filtered.get(selected) {
                        let name = name.to_string();
                        if let Some(bar) = &mut self.macro_bar {
                            bar.input.set_text(name);
                            bar.selected = 0;
                        }
                    }
                }
            }
            _ => {
                if let Some(bar) = &mut self.macro_bar {
                    let changed = bar.input.handle_key(key);
                    if changed {
                        bar.selected = 0;
                    }
                }
            }
        }
        false
    }

    pub(super) fn open_macro_bar(&mut self) {
        if self.filtered_macros("").is_empty() {
            self.set_info("No macros defined for this surface.");
            return;
        }
        let prev = self.input_target;
        self.macro_bar = Some(MacroBarState {
            input: TextInput::new(),
            selected: 0,
            previous_input_target: prev,
        });
        self.input_target = InputTarget::None;
        self.terminal_selection = None;
    }

    fn close_macro_bar(&mut self) {
        if let Some(bar) = self.macro_bar.take() {
            self.input_target = bar.previous_input_target;
        }
    }

    /// Whether the macro editor's multiline body is engaged for typing. The engage
    /// step exists because Enter is both content in a multiline field and the confirm
    /// key in every modal; Tab is not content, so the mode is not built around it.
    pub(super) fn macro_text_engaged(&self) -> bool {
        self.input_target == InputTarget::MacroText
    }

    /// The macro editor's current focus, or `None` when the editor is not open.
    fn macro_edit_focus(&self) -> Option<MacroEditFocus> {
        match &self.prompt {
            PromptState::EditMacros {
                editing: Some(state),
                pending_delete: None,
                ..
            } => Some(state.focus),
            _ => None,
        }
    }

    pub(super) fn handle_edit_macros_key(&mut self, key: KeyEvent) -> bool {
        if matches!(
            self.prompt,
            PromptState::EditMacros {
                pending_delete: Some(_),
                ..
            }
        ) {
            return self.handle_confirm_delete_macro_key(key);
        }

        if let Some(focus) = self.macro_edit_focus() {
            return self.handle_macro_editor_key(key, focus);
        }

        let PromptState::EditMacros {
            entries,
            selected,
            editing,
            ..
        } = &mut self.prompt
        else {
            return false;
        };

        // ── List view: an ordinary Picker ─────────────────────────────────
        // Every key resolves through the bindings, as the provider and theme pickers
        // do, so a rebind cannot leave the footer naming one key and the modal another.
        let action = self
            .bindings
            .lookup(&key, BindingScope::MacroList)
            .or_else(|| self.bindings.lookup(&key, BindingScope::Palette))
            .or_else(|| self.bindings.lookup(&key, BindingScope::Dialog));
        match action {
            Some(Action::CloseOverlay) => {
                self.prompt = PromptState::None;
            }
            Some(Action::MoveDown) if !entries.is_empty() && *selected + 1 < entries.len() => {
                *selected += 1;
            }
            Some(Action::MoveUp) if *selected > 0 => {
                *selected -= 1;
            }
            Some(Action::Confirm) => {
                self.open_selected_macro_for_edit();
            }
            Some(Action::NewMacro) => {
                *editing = Some(MacroEditState {
                    id: None,
                    name_input: TextInput::new(),
                    text_input: TextInput::new().with_multiline(8),
                    surface: MacroSurface::default(),
                    focus: MacroEditFocus::Name,
                });
            }
            Some(Action::DeleteMacro) => {
                // Stage confirmation for deleting the selected macro.
                if let Some((name, _, _)) = entries.get(*selected) {
                    let name = name.clone();
                    let PromptState::EditMacros { pending_delete, .. } = &mut self.prompt else {
                        return false;
                    };
                    *pending_delete = Some(PendingMacroDelete {
                        name,
                        focus: ConfirmFocus::Cancel,
                    });
                }
            }
            _ => {}
        }
        false
    }

    /// Open the highlighted macro in the editor. Shared by the confirm key and
    /// by a double click on the row, so the two cannot drift.
    pub(super) fn open_selected_macro_for_edit(&mut self) {
        let PromptState::EditMacros {
            entries,
            selected,
            editing,
            ..
        } = &mut self.prompt
        else {
            return;
        };
        let Some((name, text, surface)) = entries.get(*selected) else {
            return;
        };
        let name = name.clone();
        let text = text.clone();
        let surface = *surface;
        *editing = Some(MacroEditState {
            id: Some(name.clone()),
            name_input: TextInput::with_text(name),
            text_input: TextInput::with_text(text).with_multiline(8),
            surface,
            focus: MacroEditFocus::Name,
        });
    }

    /// Move the macro list's selection cursor, as a click on a row does.
    pub(super) fn set_macro_list_selection(&mut self, index: usize) {
        if let PromptState::EditMacros {
            entries, selected, ..
        } = &mut self.prompt
            && index < entries.len()
        {
            *selected = index;
        }
    }

    /// The macro editor's key handling: movement moves focus, Space acts on what has
    /// focus, and Escape cancels except inside the engaged body, where it only leaves
    /// edit mode; `configure_startup_command_escape_exits_edit_mode_only` pins that.
    fn handle_macro_editor_key(&mut self, key: KeyEvent, focus: MacroEditFocus) -> bool {
        // ── The engaged body owns every key but the exit binding ──────────
        if focus == MacroEditFocus::Text && self.macro_text_engaged() {
            if let Some(Action::ExitCommitInput) =
                self.bindings.lookup(&key, BindingScope::CommitInput)
            {
                self.input_target = InputTarget::None;
                return false;
            }
            let clear = matches!(
                self.bindings.lookup(&key, BindingScope::CommitInput),
                Some(Action::ClearTextField)
            );
            if let Some(state) = self.macro_edit_state_mut() {
                if clear {
                    state.text_input.clear();
                } else {
                    state.text_input.handle_key(key);
                }
            }
            return false;
        }

        // A focused text field owns plain characters and horizontal arrows, so those
        // never reach the bindings; an unengaged body owns nothing, so movement works.
        let owned_by_field = focus.owns_keys(if self.macro_text_engaged() {
            FieldEngagement::Engaged
        } else {
            FieldEngagement::Unengaged
        }) && text_field_owns_key(key, self.extended_keys);
        let action = if owned_by_field {
            None
        } else {
            self.bindings.lookup(&key, BindingScope::Dialog)
        };

        // Space is hardcoded, never a binding: it is the universal "act on the
        // focused control" key.
        let is_space = key.code == KeyCode::Char(' ');

        match action {
            Some(Action::CloseOverlay) => {
                self.cancel_macro_edit();
                return false;
            }
            Some(Action::ToggleSelection) => {
                self.focus_next_macro_edit_control(focus_move_step(key));
                return false;
            }
            Some(Action::ClearTextField) if focus == MacroEditFocus::Text => {
                // "Empty the focused full-text field" applies to the body whether or
                // not it is engaged, so this arm sits outside the engaged branch.
                if let Some(state) = self.macro_edit_state_mut() {
                    state.text_input.clear();
                }
                return false;
            }
            Some(Action::Confirm) => {
                // Enter on the unengaged body engages it: once engaged Enter is
                // content, so Save carries submit. From the name field, selector, or Save it submits.
                match focus {
                    MacroEditFocus::Cancel => self.cancel_macro_edit(),
                    MacroEditFocus::Text => self.engage_macro_text(),
                    _ => self.save_macro_edit(),
                }
                return false;
            }
            _ => {}
        }

        match focus {
            MacroEditFocus::Surface if is_space => {
                if let Some(state) = self.macro_edit_state_mut() {
                    state.surface = state.surface.next();
                }
            }
            MacroEditFocus::Cancel if is_space => self.cancel_macro_edit(),
            MacroEditFocus::Save if is_space => self.save_macro_edit(),
            MacroEditFocus::Name => {
                if let Some(state) = self.macro_edit_state_mut() {
                    state.name_input.handle_key(key);
                }
            }
            MacroEditFocus::Text => {
                // Engaging is an explicit act, never a side effect of typing; resolving
                // `EngageCommitInput` through the bindings gives the default `i` and honours a rebind.
                if matches!(
                    self.bindings.lookup(&key, BindingScope::Files),
                    Some(Action::EngageCommitInput)
                ) {
                    self.engage_macro_text();
                }
            }
            MacroEditFocus::Surface | MacroEditFocus::Cancel | MacroEditFocus::Save => {}
        }
        false
    }

    /// The three `Configure*` modals' key handling: an engaged field owns every key
    /// but the exit binding, movement moves focus, Space acts on focus, and Escape
    /// abandons or, inside the engaged field, only leaves edit mode.
    pub(super) fn handle_configure_modal_key(
        &mut self,
        key: KeyEvent,
        focus: ConfigureFieldFocus,
    ) -> Result<bool> {
        // ── The engaged field owns every key but the exit binding ─────────
        if self.input_target == InputTarget::StartupCommand {
            self.handle_startup_command_input_key(key);
            return Ok(false);
        }

        // "Empty the focused full-text field" applies only when the body has focus;
        // answering from every stop would read as a modal-wide clear.
        if focus == ConfigureFieldFocus::Input
            && matches!(
                self.bindings.lookup(&key, BindingScope::Dialog),
                Some(Action::ClearTextField)
            )
        {
            if let Some(input) = configure_project_text_input_mut(&mut self.prompt) {
                input.clear();
            }
            return Ok(false);
        }

        // An unengaged full-text field takes no keystrokes, so movement keys and
        // plain characters are the modal's while it is unengaged.
        let action = self
            .bindings
            .lookup(&key, BindingScope::Palette)
            .or_else(|| self.bindings.lookup(&key, BindingScope::Dialog));

        // Space is hardcoded, never a binding: it is the universal "act on the
        // focused control" key.
        let is_space = key.code == KeyCode::Char(' ');

        match action {
            Some(Action::CloseOverlay) => {
                self.cancel_configure_modal();
                return Ok(false);
            }
            Some(Action::ToggleSelection) => {
                self.focus_next_configure_control(focus_move_step(key));
                return Ok(false);
            }
            Some(Action::Confirm) => {
                // Confirm on the body engages it: once engaged Enter is content, so
                // Save carries submit; on Cancel and Save it acts directly.
                match focus {
                    ConfigureFieldFocus::Input => self.engage_configure_field(),
                    ConfigureFieldFocus::Cancel => self.cancel_configure_modal(),
                    ConfigureFieldFocus::Save => self.apply_configure_modal()?,
                }
                return Ok(false);
            }
            _ => {}
        }

        match focus {
            ConfigureFieldFocus::Cancel if is_space => self.cancel_configure_modal(),
            ConfigureFieldFocus::Save if is_space => self.apply_configure_modal()?,
            ConfigureFieldFocus::Input => {
                // Resolve the vim-style engage binding rather than hardcoding it:
                // `EngageCommitInput` defaults to `i`, so this gives the vim key.
                if matches!(
                    self.bindings.lookup(&key, BindingScope::Files),
                    Some(Action::EngageCommitInput)
                ) {
                    self.engage_configure_field();
                }
            }
            ConfigureFieldFocus::Cancel | ConfigureFieldFocus::Save => {}
        }
        Ok(false)
    }

    /// Start editing the configure modal's full-text field, caret at the end.
    fn engage_configure_field(&mut self) {
        self.input_target = InputTarget::StartupCommand;
        set_configure_focus(&mut self.prompt, ConfigureFieldFocus::Input);
        if let Some(input) = configure_project_text_input_mut(&mut self.prompt) {
            input.move_end();
        }
    }

    /// Move focus between the configure controls; leaving the field drops edit mode,
    /// so a button never sits focused behind a swallowing field.
    fn focus_next_configure_control(&mut self, direction: FocusStep) {
        self.input_target = InputTarget::None;
        if let Some(focus) = configure_focus(&self.prompt) {
            set_configure_focus(&mut self.prompt, focus.step(direction));
        }
    }

    /// Point focus at one control, for the mouse. Focusing anything other than
    /// the field leaves edit mode.
    pub(super) fn focus_configure_control(&mut self, focus: ConfigureFieldFocus) {
        if focus != ConfigureFieldFocus::Input {
            self.input_target = InputTarget::None;
        }
        set_configure_focus(&mut self.prompt, focus);
    }

    /// Abandon the configure modal. Writes nothing: Escape never saves. One
    /// opened from a project's action list steps back to it.
    pub(super) fn cancel_configure_modal(&mut self) {
        let return_to = super::project_actions::configure_return_to(&mut self.prompt);
        self.prompt = PromptState::None;
        self.input_target = InputTarget::None;
        self.return_to_project_actions(return_to);
    }

    /// Commit whichever configure modal is open.
    pub(super) fn apply_configure_modal(&mut self) -> Result<()> {
        match self.prompt {
            PromptState::ConfigureGlobalEnv { .. } => self.apply_configure_global_env(),
            PromptState::ConfigureProjectEnv { .. } => self.apply_configure_project_env(),
            PromptState::ConfigureStartupCommand { .. } => self.apply_configure_startup_command(),
            _ => Ok(()),
        }
    }

    pub(super) fn macro_edit_state_mut(&mut self) -> Option<&mut MacroEditState> {
        match &mut self.prompt {
            PromptState::EditMacros {
                editing: Some(state),
                ..
            } => Some(state),
            _ => None,
        }
    }

    /// Move focus between the macro editor's controls; leaving the body drops edit
    /// mode, so no other control sits focused behind a swallowing body.
    pub(super) fn focus_next_macro_edit_control(&mut self, direction: FocusStep) {
        self.input_target = InputTarget::None;
        if let Some(state) = self.macro_edit_state_mut() {
            state.focus = state.focus.step(direction);
        }
    }

    /// Point focus at one control, for the mouse. Focusing anything other than
    /// the body leaves edit mode.
    pub(super) fn focus_macro_edit_control(&mut self, focus: MacroEditFocus) {
        if focus != MacroEditFocus::Text {
            self.input_target = InputTarget::None;
        }
        if let Some(state) = self.macro_edit_state_mut() {
            state.focus = focus;
        }
    }

    /// Start editing the macro body, caret at the end.
    fn engage_macro_text(&mut self) {
        self.input_target = InputTarget::MacroText;
        if let Some(state) = self.macro_edit_state_mut() {
            state.focus = MacroEditFocus::Text;
            state.text_input.move_end();
        }
    }

    /// Abandon the edit and return to the macro list. Writes nothing.
    pub(super) fn cancel_macro_edit(&mut self) {
        if self.macro_text_engaged() {
            self.input_target = InputTarget::None;
        }
        if let PromptState::EditMacros { editing, .. } = &mut self.prompt {
            *editing = None;
        }
    }

    /// Write the edited macro to config and return to the list; refuses, saying why,
    /// on an empty name or body or a name another macro already uses.
    pub(super) fn save_macro_edit(&mut self) {
        let Some(state) = self.macro_edit_state_mut() else {
            return;
        };
        let name = state.name_input.text.trim().to_string();
        let text = state.text_input.text.clone();
        let surface = state.surface;
        let old_id = state.id.clone();

        if name.is_empty() {
            self.set_warning("A macro needs a name before it can be saved.");
            return;
        }
        if text.is_empty() {
            self.warn_macro_has_no_text(&name);
            return;
        }

        let PromptState::EditMacros { entries, .. } = &self.prompt else {
            return;
        };
        let taken = entries
            .iter()
            .any(|(n, _, _)| *n == name && old_id.as_deref() != Some(n.as_str()));
        if taken {
            self.warn_macro_name_taken(&name);
            return;
        }
        if self
            .macro_editor_version
            .as_ref()
            .is_some_and(|seen| *seen != dux_core::wire::macros_version(&self.engine.config.macros))
        {
            self.set_warning(
                "The macro list changed since this editor opened (a browser or the command \
                 line changed it), so nothing was saved. Your text is still here: copy what \
                 you need, then close the macro editor and open it again to see the change.",
            );
            return;
        }

        let mut candidate = self.engine.config.clone();
        // If renaming, drop the old entry so the rename does not duplicate it.
        if let Some(ref old_name) = old_id
            && *old_name != name
        {
            candidate.macros.entries.shift_remove(old_name);
        }
        candidate.macros.entries.insert(
            name.clone(),
            crate::config::MacroEntry {
                text: text.clone(),
                surface,
            },
        );
        let subject = dux_core::status_text!["macro ", q(name.clone())];
        let saved = self.save_macros(candidate, subject);
        if let WaitedSave::InTheWay(refusal) = &saved {
            self.set_error(self.engine.terminal_refusal(refusal));
            return;
        }

        if self.macro_text_engaged() {
            self.input_target = InputTarget::None;
        }
        let PromptState::EditMacros {
            entries, editing, ..
        } = &mut self.prompt
        else {
            return;
        };
        *editing = None;
        if let Some(old_name) = old_id {
            if let Some(existing) = entries.iter_mut().find(|(n, _, _)| *n == old_name) {
                existing.0.clone_from(&name);
                existing.1 = text;
                existing.2 = surface;
            } else {
                entries.push((name.clone(), text, surface));
            }
        } else {
            entries.push((name.clone(), text, surface));
        }
        entries.sort_by(|(a, _, _), (b, _, _)| a.cmp(b));
        // This save moved the list on; the editor's next one is based on it.
        self.macro_editor_version =
            Some(dux_core::wire::macros_version(&self.engine.config.macros));

        match saved {
            WaitedSave::Saved => {
                self.set_info(dux_core::status_text!["Macro ", q(&name), " saved."]);
            }
            WaitedSave::NotSaved(err) => self.set_error(dux_core::status_text![
                "Macro ",
                q(&name),
                format!(" is active this session, but saving to config failed: {err}")
            ]),
            WaitedSave::StillWriting(busy) => {
                self.apply_reaction(dux_core::engine::EventReaction::Status(busy));
            }
            WaitedSave::InTheWay(_) => {}
        }
        self.notify_companion(&dux_core::engine::EventReaction::SettingsChanged);
    }

    /// Refuse a macro save that has no body, naming the macro.
    fn warn_macro_has_no_text(&mut self, name: &str) {
        self.set_warning(dux_core::status_text![
            "Macro ",
            q(name),
            " has no text yet, so nothing was saved."
        ]);
    }

    /// Refuse a macro save whose name another macro already uses.
    fn warn_macro_name_taken(&mut self, name: &str) {
        self.set_warning(dux_core::status_text![
            "Name ",
            q(name),
            " is already in use. Choose another."
        ]);
    }

    /// Save `candidate`, whose macros the editor changed, unless a macro save
    /// still being written is in the way, even of a list memory already holds.
    /// Memory takes the macros unless the save is refused or still being written.
    fn save_macros(
        &mut self,
        candidate: crate::config::Config,
        subject: dux_core::status_text::StatusText,
    ) -> WaitedSave {
        let macros = candidate.macros.clone();
        let saved = match self
            .engine
            .change_in_the_way(|config| config.macros.clone_from(&macros))
        {
            Some(refusal) => WaitedSave::InTheWay(refusal),
            None => self.engine.save_config_waited(candidate, subject),
        };
        if matches!(saved, WaitedSave::Saved | WaitedSave::NotSaved(_)) {
            self.engine.config.macros = macros;
        }
        saved
    }

    fn handle_confirm_delete_macro_key(&mut self, key: KeyEvent) -> bool {
        let action = self.bindings.lookup(&key, BindingScope::Dialog);
        let is_space = key.code == KeyCode::Char(' ');
        let activate = matches!(action, Some(Action::Confirm)) || is_space;

        let answer = {
            let PromptState::EditMacros { pending_delete, .. } = &mut self.prompt else {
                return false;
            };
            let Some(pending) = pending_delete else {
                return false;
            };

            if matches!(action, Some(Action::CloseOverlay)) {
                *pending_delete = None;
                return false;
            }
            if matches!(action, Some(Action::ToggleSelection)) {
                pending.focus = pending.focus.toggled();
                return false;
            }
            if !activate {
                return false;
            }
            pending.focus.answer()
        };

        self.resolve_confirm_delete_macro(answer);
        false
    }

    pub(super) fn resolve_confirm_delete_macro(&mut self, answer: ConfirmAnswer) -> bool {
        let PromptState::EditMacros { pending_delete, .. } = &mut self.prompt else {
            return false;
        };
        let Some(pending) = pending_delete.take() else {
            return false;
        };

        if answer == ConfirmAnswer::Cancel {
            return false;
        }

        let name = pending.name;
        let mut candidate = self.engine.config.clone();
        candidate.macros.entries.shift_remove(&name);
        let subject = dux_core::status_text!["macro ", q(name.clone())];
        let saved = self.save_macros(candidate, subject);
        if let WaitedSave::InTheWay(refusal) = &saved {
            self.set_error(self.engine.terminal_refusal(refusal));
            return false;
        }

        let PromptState::EditMacros {
            entries, selected, ..
        } = &mut self.prompt
        else {
            return false;
        };
        entries.retain(|(n, _, _)| n != &name);
        if *selected > 0 && *selected >= entries.len() {
            *selected = entries.len().saturating_sub(1);
        }
        self.macro_editor_version =
            Some(dux_core::wire::macros_version(&self.engine.config.macros));

        match saved {
            WaitedSave::Saved => {
                self.set_info(dux_core::status_text!["Macro ", q(&name), " deleted."]);
            }
            WaitedSave::NotSaved(err) => self.set_error(dux_core::status_text![
                "Macro ",
                q(&name),
                format!(" is removed for this session, but saving to config failed: {err}")
            ]),
            WaitedSave::StillWriting(busy) => {
                self.apply_reaction(dux_core::engine::EventReaction::Status(busy));
            }
            WaitedSave::InTheWay(_) => {}
        }
        self.notify_companion(&dux_core::engine::EventReaction::SettingsChanged);
        false
    }

    pub(super) fn click_macro_text_input(&mut self, mouse: MouseEvent) {
        let double_click = self.register_mouse_click(MouseClickTarget::MacroTextInput, None);
        self.focus_macro_edit_control(MacroEditFocus::Text);
        self.set_macro_text_cursor_from_mouse(mouse.column, mouse.row);
        if double_click {
            self.input_target = InputTarget::MacroText;
        }
    }

    pub(super) fn click_macro_list_item(&mut self, index: usize) {
        let double_click = self.register_mouse_click(MouseClickTarget::CommandPalette, Some(index));
        self.set_macro_list_selection(index);
        if double_click {
            self.open_selected_macro_for_edit();
        }
    }

    pub(super) fn click_macro_surface_option(&mut self, index: usize) {
        self.focus_macro_edit_control(MacroEditFocus::Surface);
        let picked = [
            MacroSurface::Agent,
            MacroSurface::Terminal,
            MacroSurface::Both,
        ]
        .get(index)
        .copied();
        if let (Some(picked), Some(state)) = (picked, self.macro_edit_state_mut()) {
            state.surface = picked;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::app::PromptMouseTarget;
    use crate::app::test_support::*;
    use crate::app::{CenterMode, FocusPane, FullscreenOverlay, OverlayMouseLayout};
    use crate::keybindings::RuntimeBindings;
    use crate::model::SessionSurface;
    use crate::pty::PtyClient;
    use crossterm::event::{KeyModifiers, MouseButton, MouseEventKind};
    use dux_core::ids::TabId;
    use ratatui::layout::Rect;

    #[test]
    fn out_of_range_macro_surface_click_moves_focus_without_changing_value() {
        let mut app = app_with_two_macros();
        open_macro_editor(&mut app);
        let before = macro_edit(&app).surface;

        assert!(!app.dispatch_prompt_target_action(
            PromptMouseTarget::MacroSurfaceOption(usize::MAX),
            mouse(MouseEventKind::Down(MouseButton::Left), 0, 0),
        ));

        assert_eq!(macro_focus(&app), MacroEditFocus::Surface);
        assert_eq!(macro_edit(&app).surface, before);
    }

    // ── The dual-mode configure modals: engage, commit, abandon ─────────────
    //
    // The three `Configure*` modals hold a full-text field, so Enter is content
    // once the field is engaged and cannot also be "submit". These tests pin the
    // replacement contract: the confirm key ENGAGES the field, typing alone does
    // not, and the modal still has a reachable way to both commit and abandon.

    #[test]
    fn configure_modal_confirm_engages_the_field_instead_of_saving() {
        for which in CONFIGURE_MODALS {
            let mut app = test_app(default_bindings());
            let project_id = app.engine.projects[0].id.clone();
            app.prompt = configure_prompt(which, &project_id, CONFIGURE_BODY);
            app.input_target = InputTarget::None;

            app.handle_key(key(KeyCode::Enter)).expect("confirm key");

            assert_eq!(
                app.input_target,
                InputTarget::StartupCommand,
                "{which}: the confirm key must ENGAGE the full-text field"
            );
            assert!(
                !matches!(app.prompt, PromptState::None),
                "{which}: engaging must leave the modal open"
            );
            assert!(
                !configure_wrote(&app, which),
                "{which}: engaging must not write anything"
            );
        }
    }

    #[test]
    fn configure_modal_typing_alone_does_not_engage_the_field() {
        for which in CONFIGURE_MODALS {
            let mut app = test_app(default_bindings());
            let project_id = app.engine.projects[0].id.clone();
            app.prompt = configure_prompt(which, &project_id, CONFIGURE_BODY);
            app.input_target = InputTarget::None;

            // `x` is not the engage binding, so it must be dropped: an unengaged
            // full-text field takes no keystrokes.
            app.handle_key(key(KeyCode::Char('x'))).expect("plain key");

            assert_eq!(
                app.input_target,
                InputTarget::None,
                "{which}: a plain character must not auto-engage the field"
            );
            assert_eq!(
                configure_project_text_input(&app.prompt).map(|input| input.text.as_str()),
                Some(CONFIGURE_BODY),
                "{which}: a plain character must not reach an unengaged field"
            );
        }
    }

    #[test]
    fn configure_modal_engage_binding_still_engages_the_field() {
        for which in CONFIGURE_MODALS {
            let mut app = test_app(default_bindings());
            let project_id = app.engine.projects[0].id.clone();
            app.prompt = configure_prompt(which, &project_id, CONFIGURE_BODY);
            app.input_target = InputTarget::None;

            let engage = app
                .bindings
                .first_key_reaching(Action::EngageCommitInput, |_| true)
                .expect("an engage binding");
            app.handle_key(press(engage)).expect("engage");

            assert_eq!(
                app.input_target,
                InputTarget::StartupCommand,
                "{which}: the engage binding must engage the field"
            );
            assert_eq!(
                configure_project_text_input(&app.prompt).map(|input| input.text.as_str()),
                Some(CONFIGURE_BODY),
                "{which}: engaging must not type the engage key into the body"
            );
        }
    }

    /// The no-stuck-state property. From the state the modal OPENS in, moving
    /// focus and confirming must be able to reach BOTH outcomes: a commit and an
    /// abandon. The search is bounded and order-free on purpose, so it pins the
    /// property rather than one particular focus order.
    #[test]
    fn configure_modal_can_reach_both_a_commit_and_an_abandon() {
        for which in CONFIGURE_MODALS {
            let mut committed = false;
            let mut abandoned = false;
            for moves in 0..6 {
                let mut app = test_app(default_bindings());
                let project_id = app.engine.projects[0].id.clone();
                app.prompt = configure_prompt(which, &project_id, CONFIGURE_BODY);
                app.input_target = InputTarget::None;

                for _ in 0..moves {
                    app.handle_key(key(KeyCode::Tab)).expect("move focus");
                }
                app.handle_key(key(KeyCode::Enter)).expect("confirm");

                let closed = matches!(app.prompt, PromptState::None);
                let wrote = configure_wrote(&app, which);
                committed |= closed && wrote;
                abandoned |= closed && !wrote;
            }
            assert!(
                committed,
                "{which}: no reachable path commits the modal, so the user is stuck"
            );
            assert!(
                abandoned,
                "{which}: no reachable path abandons the modal without writing"
            );
        }
    }

    #[test]
    fn configure_modal_escape_from_the_unengaged_state_abandons_without_writing() {
        for which in CONFIGURE_MODALS {
            let mut app = test_app(default_bindings());
            let project_id = app.engine.projects[0].id.clone();
            app.prompt = configure_prompt(which, &project_id, CONFIGURE_BODY);
            app.input_target = InputTarget::None;

            app.handle_key(key(KeyCode::Esc)).expect("escape");

            assert!(
                matches!(app.prompt, PromptState::None),
                "{which}: Escape closes the modal"
            );
            assert!(!configure_wrote(&app, which), "{which}: Escape never saves");
        }
    }

    #[test]
    fn configure_modal_click_on_a_wrapped_row_lands_on_that_row() {
        for which in CONFIGURE_MODALS {
            let mut app = test_app(default_bindings());
            let project_id = app.engine.projects[0].id.clone();
            app.prompt = configure_prompt(which, &project_id, "");
            let (input, _, _) = configure_modal_rects(&mut app);
            let first = "x".repeat(usize::from(input.width) + 10);
            app.prompt = configure_prompt(which, &project_id, &format!("{first}\nsecond"));
            configure_modal_rects(&mut app);

            app.handle_mouse(mouse(
                MouseEventKind::Down(MouseButton::Left),
                input.x + 3,
                input.y + 1,
            ));

            let cursor = configure_project_text_input(&app.prompt).map(|field| field.cursor);
            assert_eq!(
                cursor,
                Some(usize::from(input.width) + 3),
                "{which}: the second row on screen is the wrapped tail of the first line"
            );
        }
    }

    #[test]
    fn configure_modal_clicking_save_commits_and_clicking_cancel_abandons() {
        for which in CONFIGURE_MODALS {
            // Save.
            let mut app = test_app(default_bindings());
            let project_id = app.engine.projects[0].id.clone();
            app.prompt = configure_prompt(which, &project_id, CONFIGURE_BODY);
            let (_, _, save) = configure_modal_rects(&mut app);
            let (x, y) = (save.x + save.width / 2, save.y + save.height / 2);
            app.handle_mouse(mouse(MouseEventKind::Down(MouseButton::Left), x, y));
            app.handle_mouse(mouse(MouseEventKind::Up(MouseButton::Left), x, y));
            assert!(
                matches!(app.prompt, PromptState::None),
                "{which}: clicking Save closes the modal"
            );
            assert!(
                configure_wrote(&app, which),
                "{which}: clicking Save must commit"
            );

            // Cancel.
            let mut app = test_app(default_bindings());
            let project_id = app.engine.projects[0].id.clone();
            app.prompt = configure_prompt(which, &project_id, CONFIGURE_BODY);
            let (_, cancel, _) = configure_modal_rects(&mut app);
            let (x, y) = (cancel.x + cancel.width / 2, cancel.y + cancel.height / 2);
            app.handle_mouse(mouse(MouseEventKind::Down(MouseButton::Left), x, y));
            app.handle_mouse(mouse(MouseEventKind::Up(MouseButton::Left), x, y));
            assert!(
                matches!(app.prompt, PromptState::None),
                "{which}: clicking Cancel closes the modal"
            );
            assert!(
                !configure_wrote(&app, which),
                "{which}: clicking Cancel must write nothing"
            );
        }
    }

    #[test]
    fn configure_modal_double_clicking_the_field_engages_it() {
        for which in CONFIGURE_MODALS {
            let mut app = test_app(default_bindings());
            let project_id = app.engine.projects[0].id.clone();
            app.prompt = configure_prompt(which, &project_id, "one\ntwo\nthree");
            let (input, _, _) = configure_modal_rects(&mut app);
            let (x, y) = (input.x + 2, input.y + 1);

            app.handle_mouse(mouse(MouseEventKind::Down(MouseButton::Left), x, y));
            assert_eq!(
                app.input_target,
                InputTarget::None,
                "{which}: one click only places the caret"
            );

            app.handle_mouse(mouse(MouseEventKind::Down(MouseButton::Left), x, y));
            assert_eq!(
                app.input_target,
                InputTarget::StartupCommand,
                "{which}: a double click engages the field"
            );
        }
    }

    /// A click on the body must MOVE FOCUS onto the body, not merely place the
    /// caret in it. `modal::click_target` states the two-step contract, focus
    /// then act, and skipping the first step strands the visible focus ring on
    /// whichever control last had it. With focus left behind on Cancel, the very
    /// next confirm key abandons the modal and throws the typing away.
    #[test]
    fn configure_modal_clicking_the_field_moves_focus_to_it() {
        for which in CONFIGURE_MODALS {
            let mut app = test_app(default_bindings());
            let project_id = app.engine.projects[0].id.clone();
            app.prompt = configure_prompt(which, &project_id, "one\ntwo\nthree");
            app.focus_configure_control(ConfigureFieldFocus::Cancel);
            let (input, _, _) = configure_modal_rects(&mut app);

            app.handle_mouse(mouse(
                MouseEventKind::Down(MouseButton::Left),
                input.x + 2,
                input.y + 1,
            ));

            assert_eq!(
                configure_focus(&app.prompt),
                Some(ConfigureFieldFocus::Input),
                "{which}: clicking the body must move focus onto it"
            );
        }
    }

    /// The text-loss journey end to end: click into the body from a button,
    /// engage, type, leave edit mode, confirm. Every step must keep the typing
    /// and keep the modal open.
    #[test]
    fn configure_modal_text_typed_after_a_click_is_not_discarded_by_confirm() {
        for which in CONFIGURE_MODALS {
            let mut app = test_app(default_bindings());
            let project_id = app.engine.projects[0].id.clone();
            app.prompt = configure_prompt(which, &project_id, "");
            app.focus_configure_control(ConfigureFieldFocus::Cancel);
            let (input, _, _) = configure_modal_rects(&mut app);
            let (x, y) = (input.x + 1, input.y);

            app.handle_mouse(mouse(MouseEventKind::Down(MouseButton::Left), x, y));
            app.handle_mouse(mouse(MouseEventKind::Down(MouseButton::Left), x, y));
            assert_eq!(
                app.input_target,
                InputTarget::StartupCommand,
                "{which}: the double click engages the field"
            );
            for ch in CONFIGURE_BODY.chars() {
                app.handle_key(key(KeyCode::Char(ch))).expect("type");
            }

            // Leave edit mode. The modal stays open, and focus stays on the body.
            app.handle_key(key(KeyCode::Esc)).expect("exit edit mode");
            assert_eq!(
                configure_focus(&app.prompt),
                Some(ConfigureFieldFocus::Input),
                "{which}: leaving edit mode keeps focus on the field"
            );
            assert_eq!(
                configure_project_text_input(&app.prompt).map(|field| field.text.as_str()),
                Some(CONFIGURE_BODY),
                "{which}: the typed text is still in the field"
            );

            // The confirm key acts on the FOCUSED control, which is the body, so
            // it re-engages rather than running a button the user never focused.
            app.handle_key(key(KeyCode::Enter)).expect("confirm");
            assert!(
                !matches!(app.prompt, PromptState::None),
                "{which}: confirm on the body must not close the modal"
            );
            assert_eq!(
                configure_project_text_input(&app.prompt).map(|field| field.text.as_str()),
                Some(CONFIGURE_BODY),
                "{which}: the typed text survives the confirm key"
            );
        }
    }

    /// The macro bar suspends the pane for the mouse exactly as it does for
    /// keys (`center_typeable()` excludes it): a click inside the agent area
    /// with the bar open is NOT forwarded.
    #[test]
    fn windowed_click_is_not_forwarded_while_the_macro_bar_is_open() {
        let mut app = test_app(default_bindings());
        install_mouse_forward_child(&mut app, "\\033[?1000h");
        app.macro_bar = Some(crate::app::MacroBarState {
            input: TextInput::new(),
            selected: 0,
            previous_input_target: InputTarget::None,
        });

        app.handle_mouse(mouse(MouseEventKind::Down(MouseButton::Left), 30, 5));

        assert_eq!(app.center_mouse_forward, None);
        std::thread::sleep(std::time::Duration::from_millis(300));
        let rendered = forwarded_echo(&app);
        assert!(
            !rendered.contains("[<"),
            "a click while the macro bar is open must not reach the child; got {rendered:?}"
        );
    }

    #[test]
    fn macro_bar_interception_flushes_and_stamps_earlier_bytes() {
        let (mut app, slot_tab) = app_with_live_agent_pty();
        app.engine.config.macros.entries.insert(
            "test".to_string(),
            crate::config::MacroEntry {
                text: "hello".to_string(),
                surface: crate::config::MacroSurface::Agent,
            },
        );

        app.process_raw_input_bytes(b"x\x1c");

        assert!(
            app.macro_bar.is_some(),
            "the intercept must open the macro bar"
        );
        assert_eq!(app.input_target, InputTarget::None);
        assert_eq!(app.raw_input_buf, Vec::<u8>::new());
        assert_eq!(app.raw_input_parser.pending(), b"");
        assert!(
            app.engine.pty_input.contains_key(&slot_tab),
            "bytes before the intercept must be flushed and stamped first"
        );
    }

    /// The macro bar is handled before the bypass and makes the pane
    /// non-typeable besides, so its Tab completion survives the option too.
    #[test]
    fn the_macro_bars_tab_completion_still_works_when_the_option_is_on() {
        let mut app = app_with_minimized_typeable_agent();
        app.engine.config.ui.tab_reaches_agent = true;
        let session_id = app.engine.sessions[0].id.clone();
        let slot_tab = app.engine.sessions[0].slot_tab_id().to_string();
        app.engine.config.macros.entries.insert(
            "greet".to_string(),
            crate::config::MacroEntry {
                text: "hello".to_string(),
                surface: crate::config::MacroSurface::Agent,
            },
        );
        app.open_macro_bar();
        assert!(app.macro_bar.is_some(), "test setup: the bar must be open");
        app.engine.pty_input.remove(&session_id);

        tap_center(&mut app, KeyCode::Tab, KeyModifiers::NONE);

        assert_eq!(
            app.macro_bar.as_ref().map(|bar| bar.input.text.as_str()),
            Some("greet"),
            "Tab must complete the macro name"
        );
        assert!(
            !app.engine.pty_input.contains_key(&slot_tab),
            "the completing Tab must not also reach the agent"
        );
    }

    #[test]
    fn macro_list_moves_its_selection_with_the_bound_movement_key() {
        let mut app = app_with_two_macros_bound(bindings_with_overrides(&[
            (Action::MoveDown, &["ctrl-n"]),
            (Action::MoveUp, &["ctrl-e"]),
        ]));
        assert_eq!(macro_list_selected(&app), 0);
        app.handle_key(KeyEvent::new(KeyCode::Char('n'), KeyModifiers::CONTROL))
            .expect("handle rebound move-down");
        assert_eq!(
            macro_list_selected(&app),
            1,
            "the macro list must resolve movement through the bindings, not hardcode j/Down"
        );
        app.handle_key(KeyEvent::new(KeyCode::Char('e'), KeyModifiers::CONTROL))
            .expect("handle rebound move-up");
        assert_eq!(macro_list_selected(&app), 0);
    }

    #[test]
    fn macro_list_closes_and_confirms_through_the_bindings() {
        let mut app = app_with_two_macros_bound(bindings_with_overrides(&[
            (Action::Confirm, &["ctrl-y"]),
            (Action::CloseOverlay, &["ctrl-q"]),
        ]));
        app.handle_key(KeyEvent::new(KeyCode::Char('y'), KeyModifiers::CONTROL))
            .expect("handle rebound confirm");
        assert!(
            matches!(
                app.prompt,
                PromptState::EditMacros {
                    editing: Some(_),
                    ..
                }
            ),
            "the rebound confirm key must open the selected macro for editing"
        );

        let mut app = app_with_two_macros_bound(bindings_with_overrides(&[(
            Action::CloseOverlay,
            &["ctrl-q"],
        )]));
        app.handle_key(KeyEvent::new(KeyCode::Char('q'), KeyModifiers::CONTROL))
            .expect("handle rebound close");
        assert!(
            matches!(app.prompt, PromptState::None),
            "the rebound close key must close the macro list"
        );
    }

    #[test]
    fn macro_list_new_and_delete_are_bindings_not_hardcoded_letters() {
        let mut app =
            app_with_two_macros_bound(bindings_with_overrides(&[(Action::NewMacro, &["ctrl-t"])]));
        app.handle_key(KeyEvent::new(KeyCode::Char('t'), KeyModifiers::CONTROL))
            .expect("handle rebound new-macro");
        assert!(
            matches!(
                app.prompt,
                PromptState::EditMacros {
                    editing: Some(ref state),
                    ..
                } if state.id.is_none()
            ),
            "the rebound new-macro key must open a blank editor"
        );

        let mut app = app_with_two_macros_bound(bindings_with_overrides(&[(
            Action::DeleteMacro,
            &["ctrl-x"],
        )]));
        app.handle_key(KeyEvent::new(KeyCode::Char('x'), KeyModifiers::CONTROL))
            .expect("handle rebound delete-macro");
        assert_eq!(
            pending_delete_state(&app).map(|(name, _)| name),
            Some("greet")
        );
    }

    #[test]
    fn macro_list_rows_are_clickable() {
        use ratatui::Terminal;
        use ratatui::backend::TestBackend;
        let mut app = app_with_two_macros_bound(default_bindings());
        let backend = TestBackend::new(120, 40);
        let mut terminal = Terminal::new(backend).expect("terminal");
        terminal.draw(|frame| app.render(frame)).expect("render");

        let OverlayMouseLayout::EditMacroList { list, .. } = app.overlay_layout.active else {
            panic!(
                "the macro list must publish its rows, got {:?}",
                app.overlay_layout.active
            );
        };
        // Coordinates come from the published rect, never from a string offset.
        let second_row = MouseEvent {
            kind: MouseEventKind::Down(MouseButton::Left),
            column: list.x + 2,
            row: list.y + 1,
            modifiers: KeyModifiers::NONE,
        };
        app.handle_mouse(second_row);
        assert_eq!(
            macro_list_selected(&app),
            1,
            "clicking a macro row must select it"
        );
    }

    #[test]
    fn macro_delete_key_stages_confirmation_without_mutating_config() {
        let mut app = app_with_two_macros();

        app.handle_key(KeyEvent::new(KeyCode::Char('d'), KeyModifiers::NONE))
            .expect("handle d");

        assert_eq!(pending_delete_state(&app), Some(("greet", false)));
        assert_eq!(
            app.engine.config.macros.entries.len(),
            2,
            "macro must not be removed from config until confirmed"
        );
        assert!(app.engine.config.macros.entries.contains_key("greet"));
    }

    #[test]
    fn macro_delete_esc_clears_pending_without_deleting() {
        let mut app = app_with_two_macros();
        app.handle_key(KeyEvent::new(KeyCode::Char('d'), KeyModifiers::NONE))
            .expect("handle d");
        assert!(pending_delete_state(&app).is_some());

        app.handle_key(KeyEvent::new(KeyCode::Esc, KeyModifiers::NONE))
            .expect("handle esc");

        assert!(pending_delete_state(&app).is_none());
        assert!(
            matches!(app.prompt, PromptState::EditMacros { .. }),
            "macro editor should remain open after dismissing the confirm dialog"
        );
        assert_eq!(app.engine.config.macros.entries.len(), 2);
    }

    #[test]
    fn macro_delete_tab_toggles_confirm_button_focus() {
        let mut app = app_with_two_macros();
        app.handle_key(KeyEvent::new(KeyCode::Char('d'), KeyModifiers::NONE))
            .expect("handle d");
        assert_eq!(pending_delete_state(&app), Some(("greet", false)));

        app.handle_key(KeyEvent::new(KeyCode::Tab, KeyModifiers::NONE))
            .expect("handle tab");
        assert_eq!(pending_delete_state(&app), Some(("greet", true)));

        app.handle_key(KeyEvent::new(KeyCode::Tab, KeyModifiers::NONE))
            .expect("handle tab");
        assert_eq!(pending_delete_state(&app), Some(("greet", false)));
    }

    #[test]
    fn macro_delete_enter_on_cancel_is_noop() {
        let mut app = app_with_two_macros();
        app.handle_key(KeyEvent::new(KeyCode::Char('d'), KeyModifiers::NONE))
            .expect("handle d");

        app.handle_key(KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE))
            .expect("handle enter");

        assert!(pending_delete_state(&app).is_none());
        assert_eq!(app.engine.config.macros.entries.len(), 2);
        assert!(app.engine.config.macros.entries.contains_key("greet"));
    }

    #[test]
    fn macro_delete_enter_on_delete_removes_and_persists() {
        let mut app = app_with_two_macros();
        let config_path = app.engine.paths.config_path.clone();
        app.handle_key(KeyEvent::new(KeyCode::Char('d'), KeyModifiers::NONE))
            .expect("handle d");
        app.handle_key(KeyEvent::new(KeyCode::Tab, KeyModifiers::NONE))
            .expect("handle tab");

        app.handle_key(KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE))
            .expect("handle enter");

        assert!(pending_delete_state(&app).is_none());
        assert!(
            !app.engine.config.macros.entries.contains_key("greet"),
            "macro should be removed from in-memory config"
        );
        assert_eq!(app.engine.config.macros.entries.len(), 1);

        if let PromptState::EditMacros { entries, .. } = &app.prompt {
            assert!(
                entries.iter().all(|(n, _, _)| n != "greet"),
                "EditMacros snapshot should reflect the deletion"
            );
        } else {
            panic!("expected EditMacros prompt after resolving delete");
        }

        assert!(
            config_path.exists(),
            "config file should have been written to disk"
        );
        let disk = std::fs::read_to_string(&config_path).expect("read config");
        assert!(
            !disk.contains("greet"),
            "deleted macro should not appear in saved config"
        );
    }

    #[test]
    fn macro_delete_surfaces_save_failure_on_status_line() {
        let mut app = app_with_two_macros();
        // Point the config writer at a nonexistent path so save_eager fails.
        // (Changing paths.config_path alone does not affect save_eager because
        // the queue was already initialised with the original path; we must
        // replace the writer itself.)
        app.engine.config_writer =
            dux_core::config_queue::ConfigWriteQueue::new("/nonexistent/dir/cfg.toml".into());

        app.handle_key(KeyEvent::new(KeyCode::Char('d'), KeyModifiers::NONE))
            .expect("handle d");
        app.handle_key(KeyEvent::new(KeyCode::Tab, KeyModifiers::NONE))
            .expect("handle tab");
        app.handle_key(KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE))
            .expect("handle enter");

        assert_eq!(
            app.status.tone(),
            crate::statusline::StatusTone::Error,
            "save failure should produce an error-toned status message"
        );
        let msg = app.status.message();
        assert!(
            msg.contains("greet"),
            "status message should name the affected macro, got: {msg}"
        );
        assert!(
            msg.to_lowercase().contains("config"),
            "status message should mention config, got: {msg}"
        );
    }

    #[test]
    fn macro_delete_space_activates_focused_button() {
        let mut app = app_with_two_macros();
        app.handle_key(KeyEvent::new(KeyCode::Char('d'), KeyModifiers::NONE))
            .expect("handle d");

        // Space on Cancel (default focus) should cancel without deleting.
        app.handle_key(KeyEvent::new(KeyCode::Char(' '), KeyModifiers::NONE))
            .expect("handle space");
        assert!(pending_delete_state(&app).is_none());
        assert_eq!(app.engine.config.macros.entries.len(), 2);

        // Now re-open and focus Delete, then Space should remove.
        app.handle_key(KeyEvent::new(KeyCode::Char('d'), KeyModifiers::NONE))
            .expect("handle d");
        app.handle_key(KeyEvent::new(KeyCode::Tab, KeyModifiers::NONE))
            .expect("handle tab");
        app.handle_key(KeyEvent::new(KeyCode::Char(' '), KeyModifiers::NONE))
            .expect("handle space");

        assert!(pending_delete_state(&app).is_none());
        assert!(!app.engine.config.macros.entries.contains_key("greet"));
    }

    #[test]
    fn macro_edit_escape_from_the_body_cancels_and_leaves_config_untouched() {
        // Escape must ABANDON the edit, exactly like every other text surface
        // in dux, so there is a way to back out of a change.
        let mut app = app_with_two_macros();
        open_macro_editor_on_body(&mut app);
        type_chars(&mut app, "!");

        // First Escape leaves the body's edit mode; the second cancels the edit.
        app.handle_key(KeyEvent::new(KeyCode::Esc, KeyModifiers::NONE))
            .expect("first esc");
        app.handle_key(KeyEvent::new(KeyCode::Esc, KeyModifiers::NONE))
            .expect("second esc");

        assert_eq!(
            macro_text(&app, "greet").as_deref(),
            Some("hello"),
            "cancelling must leave the previously saved macro body untouched"
        );
        assert!(
            matches!(app.prompt, PromptState::EditMacros { .. }),
            "cancelling the edit returns to the macro list, it does not close the modal"
        );
    }

    #[test]
    fn macro_edit_save_writes_the_macro_and_cancel_does_not() {
        let mut app = app_with_two_macros();
        open_macro_editor_on_body(&mut app);
        type_chars(&mut app, " there");
        app.handle_key(key(KeyCode::Esc)).expect("leave edit mode");
        set_macro_focus(&mut app, MacroEditFocus::Save);
        app.handle_key(key(KeyCode::Enter)).expect("activate Save");

        assert_eq!(
            macro_text(&app, "greet").as_deref(),
            Some("hello there"),
            "Save must write the edited body to config"
        );

        // And now the same edit, abandoned through Cancel.
        open_macro_editor_on_body(&mut app);
        type_chars(&mut app, " again");
        app.handle_key(key(KeyCode::Esc)).expect("leave edit mode");
        set_macro_focus(&mut app, MacroEditFocus::Cancel);
        app.handle_key(key(KeyCode::Enter))
            .expect("activate Cancel");

        assert_eq!(
            macro_text(&app, "greet").as_deref(),
            Some("hello there"),
            "Cancel must not write anything"
        );
        assert!(
            !macro_editing_is_open(&app),
            "Cancel returns to the macro list"
        );

        // The editor's own save moved the list on, so a second save of its
        // own still goes through. (The list re-sorted on save; point it back
        // at the same macro.)
        let select_greet = |app: &mut App| {
            if let PromptState::EditMacros {
                entries, selected, ..
            } = &mut app.prompt
            {
                *selected = entries.iter().position(|(n, _, _)| n == "greet").unwrap();
            }
        };
        select_greet(&mut app);
        open_macro_editor_on_body(&mut app);
        type_chars(&mut app, "!");
        app.handle_key(key(KeyCode::Esc)).expect("leave edit mode");
        set_macro_focus(&mut app, MacroEditFocus::Save);
        app.handle_key(key(KeyCode::Enter)).expect("activate Save");
        assert_eq!(macro_text(&app, "greet").as_deref(), Some("hello there!"));

        // Another surface changes the list while the editor is open: the save
        // is refused, the edit stays open with the typed text, and the line
        // says how to see the change.
        app.engine.config.macros.entries.insert(
            "deploy".to_string(),
            crate::config::MacroEntry {
                text: "ship it".to_string(),
                surface: crate::config::MacroSurface::Terminal,
            },
        );
        select_greet(&mut app);
        open_macro_editor_on_body(&mut app);
        type_chars(&mut app, " late");
        app.handle_key(key(KeyCode::Esc)).expect("leave edit mode");
        set_macro_focus(&mut app, MacroEditFocus::Save);
        app.handle_key(key(KeyCode::Enter)).expect("activate Save");

        assert_eq!(
            macro_text(&app, "greet").as_deref(),
            Some("hello there!"),
            "a refused save writes nothing"
        );
        assert!(macro_editing_is_open(&app), "the editor stays open");
        assert!(
            macro_edit(&app).text_input.text.ends_with(" late"),
            "the typed text is kept"
        );
        let line = app.status.text();
        assert!(line.contains("changed since"), "{line}");
        assert!(line.contains("open it again"), "{line}");
    }

    #[test]
    fn macro_edit_confirm_engages_the_unengaged_body_and_saves_from_elsewhere() {
        let mut app = app_with_two_macros();
        open_macro_editor(&mut app);
        set_macro_focus(&mut app, MacroEditFocus::Text);

        app.handle_key(key(KeyCode::Enter)).expect("confirm");

        assert_eq!(
            app.input_target,
            InputTarget::MacroText,
            "the confirm key must ENGAGE the body, not save from it"
        );
        assert!(
            macro_editing_is_open(&app),
            "engaging leaves the editor open"
        );

        // From the single-line name field the confirm key still submits: Enter
        // is unambiguous there, nothing competes for it.
        app.handle_key(key(KeyCode::Esc)).expect("leave edit mode");
        set_macro_focus(&mut app, MacroEditFocus::Name);
        app.handle_key(key(KeyCode::Enter)).expect("confirm");
        assert!(
            !macro_editing_is_open(&app),
            "the confirm key still submits from a single-line field"
        );
    }

    #[test]
    fn macro_edit_movement_keys_work_while_focus_sits_on_the_unengaged_body() {
        // The body owns no keys until it is engaged, so a movement key parked on
        // it must still move focus rather than being swallowed as content.
        for movement in [KeyCode::Left, KeyCode::Right, KeyCode::Char('h')] {
            let mut app = app_with_two_macros();
            open_macro_editor(&mut app);
            set_macro_focus(&mut app, MacroEditFocus::Text);
            let before = macro_edit(&app).text_input.text.clone();

            app.handle_key(key(movement)).expect("movement key");

            assert_ne!(
                macro_focus(&app),
                MacroEditFocus::Text,
                "{movement:?} must move focus off the unengaged body"
            );
            assert_eq!(
                macro_edit(&app).text_input.text,
                before,
                "{movement:?} must not change the body"
            );
        }
    }

    #[test]
    fn macro_edit_movement_keys_cycle_focus_both_ways_and_change_no_value() {
        let mut app = app_with_two_macros();
        open_macro_editor(&mut app);

        let before = macro_edit(&app).clone();
        assert_eq!(macro_focus(&app), MacroEditFocus::Name);

        // Forwards through every stop and back to the start.
        for expected in MACRO_FOCUS_ORDER
            .iter()
            .skip(1)
            .chain([&MacroEditFocus::Name])
        {
            app.handle_key(key(KeyCode::Tab)).expect("focus forward");
            assert_eq!(macro_focus(&app), *expected, "forward focus order");
        }

        // Backwards through every stop and back to the start.
        // Reversing the visual order from `Name` is exactly the order back.
        for expected in MACRO_FOCUS_ORDER.iter().rev() {
            app.handle_key(key(KeyCode::BackTab)).expect("focus back");
            assert_eq!(macro_focus(&app), *expected, "reverse focus order");
        }

        let after = macro_edit(&app);
        assert_eq!(after.name_input.text, before.name_input.text, "name intact");
        assert_eq!(after.text_input.text, before.text_input.text, "body intact");
        assert_eq!(after.surface, before.surface, "surface intact");
        assert_eq!(
            app.input_target,
            InputTarget::None,
            "movement never engages the body"
        );
    }

    #[test]
    fn macro_edit_space_acts_on_the_focused_control() {
        let mut app = app_with_two_macros();

        // A text field takes the space as a character.
        open_macro_editor(&mut app);
        app.handle_key(key(KeyCode::Char(' '))).expect("space");
        assert_eq!(macro_edit(&app).name_input.text, "greet ");

        // The UNENGAGED body is not a typing surface, so it takes no space.
        set_macro_focus(&mut app, MacroEditFocus::Text);
        app.handle_key(key(KeyCode::Char(' '))).expect("space");
        assert_eq!(
            macro_edit(&app).text_input.text,
            "hello",
            "an unengaged body swallows nothing"
        );
        // Engaged, it takes the space as content like any other character.
        app.handle_key(key(KeyCode::Enter))
            .expect("engage the body");
        app.handle_key(key(KeyCode::Char(' '))).expect("space");
        assert_eq!(macro_edit(&app).text_input.text, "hello ");
        app.handle_key(key(KeyCode::Esc)).expect("leave edit mode");

        // The selector advances.
        set_macro_focus(&mut app, MacroEditFocus::Surface);
        let before = macro_edit(&app).surface;
        app.handle_key(key(KeyCode::Char(' '))).expect("space");
        assert_eq!(macro_edit(&app).surface, before.next());

        // The buttons activate. Cancel first, so nothing is written.
        set_macro_focus(&mut app, MacroEditFocus::Cancel);
        app.handle_key(key(KeyCode::Char(' '))).expect("space");
        assert!(!macro_editing_is_open(&app), "Space cancelled");
        assert_eq!(macro_text(&app, "greet").as_deref(), Some("hello"));

        open_macro_editor(&mut app);
        set_macro_focus(&mut app, MacroEditFocus::Text);
        app.handle_key(key(KeyCode::Enter))
            .expect("engage the body");
        app.handle_key(key(KeyCode::Char(' '))).expect("space");
        set_macro_focus(&mut app, MacroEditFocus::Save);
        app.handle_key(key(KeyCode::Char(' '))).expect("space");
        assert!(!macro_editing_is_open(&app), "Space saved");
        assert_eq!(macro_text(&app, "greet").as_deref(), Some("hello "));
    }

    #[test]
    fn macro_edit_surface_selector_is_reachable_from_every_focus_position() {
        for start in MACRO_FOCUS_ORDER {
            let mut app = app_with_two_macros();
            open_macro_editor(&mut app);
            set_macro_focus(&mut app, start);
            let before = macro_edit(&app).surface;

            // Walk forward until the selector has focus.
            for _ in 0..MACRO_FOCUS_ORDER.len() {
                if macro_focus(&app) == MacroEditFocus::Surface {
                    break;
                }
                app.handle_key(key(KeyCode::Tab)).expect("focus forward");
            }
            assert_eq!(
                macro_focus(&app),
                MacroEditFocus::Surface,
                "the selector must be reachable from {start:?}"
            );

            app.handle_key(key(KeyCode::Char(' '))).expect("space");
            assert_eq!(
                macro_edit(&app).surface,
                before.next(),
                "the selector must be changeable from {start:?}"
            );
        }
    }

    #[test]
    fn macro_edit_engaged_body_takes_enter_as_a_newline_and_escape_only_exits_edit_mode() {
        let mut app = app_with_two_macros();
        open_macro_editor_on_body(&mut app);
        assert_eq!(
            app.input_target,
            InputTarget::MacroText,
            "reaching the body engages it for typing"
        );

        type_chars(&mut app, "one");
        app.handle_key(key(KeyCode::Enter)).expect("newline");
        type_chars(&mut app, "two");
        assert_eq!(
            macro_edit(&app).text_input.text,
            "helloone\ntwo",
            "Enter is content in the engaged body, not a confirm"
        );

        app.handle_key(key(KeyCode::Esc)).expect("exit edit mode");

        assert_eq!(
            app.input_target,
            InputTarget::None,
            "Escape leaves edit mode"
        );
        assert!(
            macro_editing_is_open(&app),
            "Escape from edit mode leaves the modal open"
        );
        assert_eq!(
            macro_edit(&app).text_input.text,
            "helloone\ntwo",
            "leaving edit mode keeps the text"
        );
        assert_eq!(
            macro_focus(&app),
            MacroEditFocus::Text,
            "leaving edit mode keeps focus on the body"
        );
    }

    #[test]
    fn macro_edit_clicking_a_control_focuses_or_activates_it() {
        let mut app = app_with_two_macros();
        open_macro_editor(&mut app);

        let (name, text, surfaces, cancel, save) = macro_editor_rects(&mut app);

        // Clicking the body focuses it; clicking it again engages it.
        click_at(&mut app, text);
        assert_eq!(macro_focus(&app), MacroEditFocus::Text);
        assert_eq!(
            app.input_target,
            InputTarget::None,
            "one click only focuses"
        );
        click_at(&mut app, text);
        assert_eq!(
            app.input_target,
            InputTarget::MacroText,
            "double click engages"
        );

        // Clicking the name field focuses it back (and leaves edit mode).
        click_at(&mut app, name);
        assert_eq!(macro_focus(&app), MacroEditFocus::Name);
        assert_eq!(app.input_target, InputTarget::None);

        // Clicking a selector option selects exactly that option.
        click_at(&mut app, surfaces[2]);
        assert_eq!(macro_edit(&app).surface, crate::config::MacroSurface::Both);
        assert_eq!(macro_focus(&app), MacroEditFocus::Surface);

        // Clicking Save writes it.
        let (_, _, _, _, save_now) = macro_editor_rects(&mut app);
        assert_eq!(save_now, save, "layout is stable across redraws");
        click_at(&mut app, save_now);
        assert!(!macro_editing_is_open(&app), "Save closed the editor");
        assert_eq!(
            app.engine.config.macros.entries["greet"].surface,
            crate::config::MacroSurface::Both,
            "Save wrote the clicked surface"
        );

        // Clicking Cancel abandons.
        open_macro_editor(&mut app);
        set_macro_focus(&mut app, MacroEditFocus::Text);
        app.handle_key(key(KeyCode::Char('X'))).expect("type");
        let (_, _, _, cancel_now, _) = macro_editor_rects(&mut app);
        assert_eq!(cancel_now, cancel, "layout is stable across redraws");
        click_at(&mut app, cancel_now);
        assert!(!macro_editing_is_open(&app), "Cancel closed the editor");
        assert_eq!(
            macro_text(&app, "greet").as_deref(),
            Some("hello"),
            "Cancel wrote nothing"
        );
    }

    #[test]
    fn macro_bar_enter_sends_text_without_bracket_paste_wrapping() {
        // Spawn a PTY running `cat -v` in raw mode. `-v` renders control
        // bytes as printable caret notation (`^[` for ESC), and raw mode
        // disables line discipline so bytes are visible immediately.
        // If the macro handler wraps the text in bracket-paste markers
        // (ESC[200~ ... ESC[201~), the terminal snapshot will contain
        // literal `^[[200` and `^[[201` strings. If the text is sent as-is,
        // only the macro text will appear.
        let mut app = test_app(default_bindings());
        let slot_tab = app.engine.sessions[0].slot_tab_id().to_string();
        let client = PtyClient::spawn(
            "sh",
            &["-c".to_string(), "stty raw -echo; exec cat -v".to_string()],
            std::path::Path::new("."),
            5,
            80,
            100,
        )
        .expect("spawn pty");
        app.engine
            .providers
            .insert(TabId::new(slot_tab.clone()), client);
        app.input_target = InputTarget::Agent;
        app.session_surface = crate::model::SessionSurface::Agent;

        // Give the shell a moment to enter raw mode and exec cat.
        std::thread::sleep(std::time::Duration::from_millis(250));

        app.engine.config.macros.entries.insert(
            "greet".to_string(),
            crate::config::MacroEntry {
                text: "hello-macro".to_string(),
                surface: crate::config::MacroSurface::Agent,
            },
        );

        app.macro_bar = Some(MacroBarState {
            input: TextInput::new(),
            selected: 0,
            previous_input_target: InputTarget::Agent,
        });

        app.handle_macro_bar_key(KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE));

        assert!(app.macro_bar.is_none(), "macro bar closes after send");
        assert_eq!(app.status.message(), "Sent macro \"greet\".");

        // Wait for cat to echo the bytes back into the embedded terminal.
        std::thread::sleep(std::time::Duration::from_millis(300));

        let provider = app.engine.providers.values().next().expect("provider");
        let snapshot = provider.snapshot();
        let rendered: String = snapshot
            .cells
            .iter()
            .map(|cell| cell.symbol.as_str())
            .collect();
        assert!(
            rendered.contains("hello-macro"),
            "terminal snapshot should contain raw macro text; got: {rendered:?}"
        );
        assert!(
            !rendered.contains("[200") && !rendered.contains("[201"),
            "macro text must not be wrapped in bracket-paste markers; got: {rendered:?}"
        );
    }

    #[test]
    fn macro_bar_enter_translates_newlines_to_alt_enter() {
        // Spawn a PTY running `cat -v` in raw mode. Control bytes render
        // as caret notation: ESC → `^[`, CR → `^M`. If newlines are sent
        // raw, `cat` would receive a literal LF which (even in raw mode)
        // would not become `^[^M` in the snapshot. If the translation
        // works, the `^[` and `^M` markers will appear between the two
        // halves of the macro text.
        let mut app = test_app(default_bindings());
        let slot_tab = app.engine.sessions[0].slot_tab_id().to_string();
        let client = PtyClient::spawn(
            "sh",
            &["-c".to_string(), "stty raw -echo; exec cat -v".to_string()],
            std::path::Path::new("."),
            5,
            80,
            100,
        )
        .expect("spawn pty");
        app.engine
            .providers
            .insert(TabId::new(slot_tab.clone()), client);
        app.input_target = InputTarget::Agent;
        app.session_surface = crate::model::SessionSurface::Agent;

        std::thread::sleep(std::time::Duration::from_millis(250));

        app.engine.config.macros.entries.insert(
            "multi".to_string(),
            crate::config::MacroEntry {
                text: "first\nsecond".to_string(),
                surface: crate::config::MacroSurface::Agent,
            },
        );

        app.macro_bar = Some(MacroBarState {
            input: TextInput::new(),
            selected: 0,
            previous_input_target: InputTarget::Agent,
        });

        app.handle_macro_bar_key(KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE));

        assert_eq!(app.status.message(), "Sent macro \"multi\".");

        std::thread::sleep(std::time::Duration::from_millis(300));

        let provider = app.engine.providers.values().next().expect("provider");
        let snapshot = provider.snapshot();
        let rendered: String = snapshot
            .cells
            .iter()
            .map(|cell| cell.symbol.as_str())
            .collect();

        assert!(
            rendered.contains("first") && rendered.contains("second"),
            "both halves of the macro text should be visible; got: {rendered:?}"
        );
        assert!(
            rendered.contains("^[") && rendered.contains("^M"),
            "newline should have been translated to ESC+CR (`^[^M`); got: {rendered:?}"
        );
    }

    /// The macro bar's chord has Center scope, so it opens
    /// while typing into the MINIMIZED pane (the chord is dux's; the typing
    /// bypass never swallows it).
    #[test]
    fn ctrl_backslash_opens_the_macro_bar_while_typing_minimized() {
        let mut app = minimized_typeable_app_with_macro();

        app.handle_key(KeyEvent::new(KeyCode::Char('\\'), KeyModifiers::CONTROL))
            .expect("handle ctrl-backslash");

        assert!(
            app.macro_bar.is_some(),
            "Ctrl-\\ must open the macro bar over the minimized typeable pane"
        );
    }

    /// A macro sent from the bar is somebody using the run, so a provider it
    /// quits inside the rapid-exit window came up and was ended on purpose: no
    /// failure is recorded, and the macro still does not light Typing.
    #[test]
    fn a_macro_bar_quit_inside_the_rapid_window_is_not_a_failed_run() {
        let mut app = test_app(default_bindings());
        let slot_tab = app.engine.sessions[0].slot_tab_id().to_owned();
        let client = PtyClient::spawn(
            "sh",
            &["-c".to_string(), "read line; exit 0".to_string()],
            std::path::Path::new("."),
            5,
            80,
            100,
        )
        .expect("spawn pty");
        app.engine.providers.insert(slot_tab.clone(), client);
        app.input_target = InputTarget::Agent;
        app.session_surface = crate::model::SessionSurface::Agent;
        app.engine.config.macros.entries.insert(
            "quit".to_string(),
            crate::config::MacroEntry {
                text: "/exit\n".to_string(),
                surface: crate::config::MacroSurface::Agent,
            },
        );
        app.macro_bar = Some(MacroBarState {
            input: TextInput::new(),
            selected: 0,
            previous_input_target: InputTarget::Agent,
        });

        app.handle_macro_bar_key(KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE));
        assert_eq!(app.status.message(), "Sent macro \"quit\".");
        assert!(
            !app.engine.is_typing(slot_tab.as_str()),
            "a macro marks the run as used without lighting Typing"
        );

        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(8);
        while !app
            .engine
            .providers
            .get_mut(slot_tab.as_ref_id())
            .is_some_and(|c| c.is_exited() && c.try_wait().is_some())
        {
            assert!(
                std::time::Instant::now() < deadline,
                "the macro never quit the provider"
            );
            std::thread::sleep(std::time::Duration::from_millis(20));
        }
        app.engine.prune_exited_ptys();

        assert!(
            !app.engine.tab_last_run_failed(slot_tab.as_str()),
            "a run a macro quit came up, so its brief end is not a failure"
        );
    }

    /// Sending a macro from the minimized bar writes to the FOCUSED center
    /// surface's PTY, exactly as the fullscreen bar does.
    #[test]
    fn minimized_macro_bar_sends_to_the_focused_surface_pty() {
        let mut app = minimized_typeable_app_with_macro();
        app.handle_key(KeyEvent::new(KeyCode::Char('\\'), KeyModifiers::CONTROL))
            .expect("open bar");
        assert!(app.macro_bar.is_some());

        // Enter goes through the ordinary handle_key ladder: the open bar
        // consumes it and sends the selected macro.
        app.handle_key(KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE))
            .expect("send macro");

        assert!(app.macro_bar.is_none(), "macro bar closes after send");
        assert_eq!(app.status.message(), "Sent macro \"greet\".");

        std::thread::sleep(std::time::Duration::from_millis(300));
        let provider = app.engine.providers.values().next().expect("provider");
        let rendered: String = provider
            .snapshot()
            .cells
            .iter()
            .map(|cell| cell.symbol.as_str())
            .collect();
        assert!(
            rendered.contains("hello-macro"),
            "the macro text must reach the focused surface's PTY; got: {rendered:?}"
        );
    }

    /// Escape closes the minimized macro bar and typing resumes: the pane is
    /// typeable again and the next plain key types into the agent.
    #[test]
    fn escape_closes_the_minimized_macro_bar_and_typing_resumes() {
        let mut app = minimized_typeable_app_with_macro();
        app.handle_key(KeyEvent::new(KeyCode::Char('\\'), KeyModifiers::CONTROL))
            .expect("open bar");
        assert!(app.macro_bar.is_some());

        app.handle_key(KeyEvent::new(KeyCode::Esc, KeyModifiers::NONE))
            .expect("close bar");

        assert!(app.macro_bar.is_none(), "Esc must close the macro bar");
        assert!(
            app.center_typeable(),
            "typing must resume once the bar closes"
        );

        app.handle_key(KeyEvent::new(KeyCode::Char('x'), KeyModifiers::NONE))
            .expect("type after close");
        std::thread::sleep(std::time::Duration::from_millis(300));
        let provider = app.engine.providers.values().next().expect("provider");
        let rendered: String = provider
            .snapshot()
            .cells
            .iter()
            .map(|cell| cell.symbol.as_str())
            .collect();
        assert!(
            rendered.contains('x'),
            "a plain key after closing the bar types into the agent; got: {rendered:?}"
        );
    }

    /// A dormant center pane has no PTY to send to, so the Center-scope chord
    /// reports that instead of opening a bar whose send would go nowhere.
    #[test]
    fn minimized_macro_bar_needs_a_live_surface() {
        let mut app = test_app(default_bindings());
        app.focus = FocusPane::Center;
        app.center_mode = CenterMode::Agent;
        // No provider inserted: the focused tab is dormant.
        app.engine.config.macros.entries.insert(
            "greet".to_string(),
            crate::config::MacroEntry {
                text: "hello-macro".to_string(),
                surface: crate::config::MacroSurface::Agent,
            },
        );

        app.handle_key(KeyEvent::new(KeyCode::Char('\\'), KeyModifiers::CONTROL))
            .expect("handle ctrl-backslash");

        assert!(
            app.macro_bar.is_none(),
            "no macro bar over a dormant pane: there is nothing to send to"
        );
    }

    #[test]
    fn change_default_provider_after_booting_with_an_unconfigured_default_writes_the_file() {
        let mut app = test_app(default_bindings());
        std::fs::write(
            &app.engine.paths.config_path,
            "[defaults]\nprovider = \"gone\"\n",
        )
        .expect("write broken default");
        app.engine.config =
            dux_core::config::load_config_for_reload(&app.engine.paths).expect("load config");
        app.engine.retune_after_config_swap();
        assert_eq!(
            app.engine.config.missing_default_provider.as_deref(),
            Some("gone")
        );

        let pick = |app: &mut App, name: &str| {
            app.open_change_default_provider_prompt();
            match &mut app.prompt {
                PromptState::ChangeDefaultProvider(prompt) => {
                    prompt.selected = prompt
                        .options
                        .iter()
                        .position(|option| option.provider.as_str() == name)
                        .expect("option present");
                }
                other => panic!("expected change-default-provider prompt, got {other:?}"),
            }
            app.apply_change_default_provider();
        };

        pick(&mut app, "codex");
        let on_disk = std::fs::read_to_string(&app.engine.paths.config_path).expect("read");
        assert!(
            on_disk.contains("provider = \"codex\"") && !on_disk.contains("\"gone\""),
            "choosing codex must replace the broken default on disk:\n{on_disk}"
        );

        std::fs::write(
            &app.engine.paths.config_path,
            "[defaults]\nprovider = \"gone\"\n",
        )
        .expect("write broken default again");
        app.engine.config =
            dux_core::config::load_config_for_reload(&app.engine.paths).expect("reload config");
        app.engine.retune_after_config_swap();
        pick(&mut app, "claude");
        let on_disk = std::fs::read_to_string(&app.engine.paths.config_path).expect("read");
        assert!(
            on_disk.contains("provider = \"claude\"") && !on_disk.contains("\"gone\""),
            "choosing claude must repair the broken default on disk:\n{on_disk}"
        );
        assert_eq!(app.engine.config.missing_default_provider.as_deref(), None);
    }

    /// The palette and the macro bar are the deliberate exception: their search
    /// cannot be turned off, because the input is the modal itself and there is
    /// nothing underneath it to return to, so one close key closes them.
    #[test]
    fn the_palette_and_the_macro_bar_still_close_on_one_press() {
        let mut app = test_app(default_bindings());
        app.prompt = PromptState::Command {
            input: TextInput::with_text("chan".to_string()),
            selected: 0,
        };
        tap(&mut app, KeyCode::Esc);
        assert!(
            matches!(app.prompt, PromptState::None),
            "one close key closes the palette even with a query typed"
        );

        let mut app = test_app(default_bindings());
        app.macro_bar = Some(MacroBarState {
            input: TextInput::with_text("gr".to_string()),
            selected: 0,
            previous_input_target: InputTarget::None,
        });
        tap(&mut app, KeyCode::Esc);
        assert!(
            app.macro_bar.is_none(),
            "one close key closes the macro bar even with a query typed"
        );
    }

    #[test]
    fn clearing_the_macro_body_follows_its_binding_while_engaged() {
        let bindings = bindings_with_overrides(&[(Action::ClearTextField, &["ctrl-u"])]);
        let mut app = test_app(bindings);
        app.prompt = PromptState::EditMacros {
            entries: Vec::new(),
            selected: 0,
            editing: Some(MacroEditState {
                id: None,
                name_input: TextInput::new(),
                text_input: TextInput::with_text("hello".to_string()).with_multiline(8),
                surface: crate::config::MacroSurface::Both,
                focus: MacroEditFocus::Text,
            }),
            pending_delete: None,
        };
        app.input_target = InputTarget::MacroText;
        app.handle_key(KeyEvent::new(KeyCode::Char('u'), KeyModifiers::CONTROL))
            .expect("handle rebound clear");
        let PromptState::EditMacros {
            editing: Some(ref state),
            ..
        } = app.prompt
        else {
            panic!("prompt changed");
        };
        assert!(
            state.text_input.text.is_empty(),
            "the rebound clear key must empty the macro body, got {:?}",
            state.text_input.text
        );
    }

    #[test]
    fn clear_text_field_empties_the_unengaged_macro_body() {
        let mut app = macro_editor_with_focus(MacroEditFocus::Text);
        assert_eq!(app.input_target, InputTarget::None, "not engaged");

        let clear = clear_text_field_key(&app);
        app.handle_key(clear).expect("clear");

        assert_eq!(
            macro_editor_body(&app),
            "",
            "focus is on the body, so the advertised key must empty it whether \
             or not it is engaged"
        );
        assert_eq!(
            app.input_target,
            InputTarget::None,
            "clearing an unengaged body must not engage it"
        );
    }

    #[test]
    fn clear_text_field_leaves_the_macro_body_alone_from_another_focus_stop() {
        for focus in [
            MacroEditFocus::Name,
            MacroEditFocus::Surface,
            MacroEditFocus::Cancel,
            MacroEditFocus::Save,
        ] {
            let mut app = macro_editor_with_focus(focus);
            let clear = clear_text_field_key(&app);
            app.handle_key(clear).expect("clear");

            assert_eq!(
                macro_editor_body(&app),
                "body",
                "{focus:?}: the body does not have focus, so it must not be emptied"
            );
            assert!(
                matches!(
                    app.prompt,
                    PromptState::EditMacros {
                        editing: Some(_),
                        ..
                    }
                ),
                "{focus:?}: the key must not close anything"
            );
        }
    }

    #[test]
    fn clear_text_field_in_a_configure_modal_only_answers_the_focused_body() {
        for which in CONFIGURE_MODALS {
            // Focused body: cleared.
            let mut app = test_app(default_bindings());
            let project_id = app.engine.projects[0].id.clone();
            app.prompt = configure_prompt(which, &project_id, CONFIGURE_BODY);
            let clear = clear_text_field_key(&app);
            app.handle_key(clear).expect("clear");
            assert_eq!(
                configure_project_text_input(&app.prompt).map(|field| field.text.as_str()),
                Some(""),
                "{which}: the focused body answers the advertised key"
            );

            // Focus on a button: untouched, the same rule the macro editor
            // follows.
            for focus in [ConfigureFieldFocus::Cancel, ConfigureFieldFocus::Save] {
                let mut app = test_app(default_bindings());
                let project_id = app.engine.projects[0].id.clone();
                app.prompt = configure_prompt(which, &project_id, CONFIGURE_BODY);
                app.focus_configure_control(focus);
                let clear = clear_text_field_key(&app);
                app.handle_key(clear).expect("clear");
                assert_eq!(
                    configure_project_text_input(&app.prompt).map(|field| field.text.as_str()),
                    Some(CONFIGURE_BODY),
                    "{which}: {focus:?} is not the body, so nothing is emptied"
                );
            }
        }
    }

    /// The macro editor names the macro it saves, deletes or fails to save as a
    /// chip.
    #[test]
    fn macro_statuses_draw_the_macro_as_a_chip() {
        // 1. Macro saved.
        let mut app = app_with_two_macros();
        open_macro_editor_on_body(&mut app);
        type_chars(&mut app, " there");
        app.handle_key(key(KeyCode::Esc)).expect("leave edit mode");
        set_macro_focus(&mut app, MacroEditFocus::Save);
        app.handle_key(key(KeyCode::Enter)).expect("activate Save");
        assert!(
            status_chip_names(&app, "macro saved").contains(&"greet".to_string()),
            "{}",
            app.status.text()
        );

        // 2. Macro deleted.
        let mut app = app_with_two_macros();
        app.prompt = PromptState::EditMacros {
            entries: vec![(
                "greet".to_string(),
                "hello".to_string(),
                crate::config::MacroSurface::Agent,
            )],
            selected: 0,
            editing: None,
            pending_delete: Some(crate::app::PendingMacroDelete {
                name: "greet".to_string(),
                focus: ConfirmFocus::Confirm,
            }),
        };
        app.resolve_confirm_delete_macro(ConfirmAnswer::Confirm);
        assert!(
            status_chip_names(&app, "macro deleted").contains(&"greet".to_string()),
            "{}",
            app.status.text()
        );

        // 3. A save and a delete the config write refuses: the macro is still
        // named, so the failure carries it too. The config file is a folder, so
        // the write cannot land.
        let mut app = app_with_two_macros();
        let config_path = app.engine.paths.config_path.clone();
        let _ = std::fs::remove_file(&config_path);
        std::fs::create_dir(&config_path).expect("a folder in the config's place");
        open_macro_editor_on_body(&mut app);
        type_chars(&mut app, " again");
        app.handle_key(key(KeyCode::Esc)).expect("leave edit mode");
        set_macro_focus(&mut app, MacroEditFocus::Save);
        app.handle_key(key(KeyCode::Enter)).expect("activate Save");
        assert!(
            status_chip_names(&app, "macro save failed").contains(&"greet".to_string()),
            "{}",
            app.status.text()
        );

        let mut app = app_with_two_macros();
        let config_path = app.engine.paths.config_path.clone();
        let _ = std::fs::remove_file(&config_path);
        std::fs::create_dir(&config_path).expect("a folder in the config's place");
        app.prompt = PromptState::EditMacros {
            entries: vec![(
                "greet".to_string(),
                "hello".to_string(),
                crate::config::MacroSurface::Agent,
            )],
            selected: 0,
            editing: None,
            pending_delete: Some(crate::app::PendingMacroDelete {
                name: "greet".to_string(),
                focus: ConfirmFocus::Confirm,
            }),
        };
        app.resolve_confirm_delete_macro(ConfirmAnswer::Confirm);
        assert!(
            status_chip_names(&app, "macro delete failed").contains(&"greet".to_string()),
            "{}",
            app.status.text()
        );
    }

    /// A macro picked from the macro bar names itself as a chip whether it was
    /// sent or one of the four ways it was not.
    #[test]
    fn macro_bar_statuses_draw_the_macro_as_a_chip() {
        // 1. Sent: a live program takes the write.
        let mut app = test_app(default_bindings());
        install_cat_pty(&mut app);
        macro_bar_on_one(&mut app, "greet");
        app.handle_macro_bar_key(key(KeyCode::Enter));
        assert_eq!(app.status.message(), "Sent macro \"greet\".");
        assert_macro_as_a_chip(&app, "macro sent");

        // 2. Nothing is running in the terminal to receive it.
        let mut app = test_app(default_bindings());
        macro_bar_on_one(&mut app, "greet");
        app.handle_macro_bar_key(key(KeyCode::Enter));
        assert!(
            app.status
                .text()
                .contains("nothing is running in this terminal"),
            "{}",
            app.status.text()
        );
        assert_macro_as_a_chip(&app, "macro stopped");

        // 3. Nobody is driving the terminal yet.
        let (mut app, _recorded, _seat) =
            crate::app::pty_ownership::tests::app_with_a_live_pty_running("cat");
        macro_bar_on_one(&mut app, "greet");
        app.handle_macro_bar_key(key(KeyCode::Enter));
        assert!(
            app.status
                .text()
                .contains("nothing is driving this terminal yet"),
            "{}",
            app.status.text()
        );
        assert_macro_as_a_chip(&app, "macro free");

        // 4. Another device drives the terminal.
        let (mut app, _recorded, seat) =
            crate::app::pty_ownership::tests::app_with_a_live_pty_running("cat");
        let browser = seat.owners.next_conn_id();
        seat.owners
            .claim_for_resize(
                "session-1-slot",
                browser,
                dux_core::pty_owners::ResizeIntent::TakeOver {
                    expected_owner: None,
                },
                Some("Chrome"),
                |_| {},
            )
            .epoch
            .expect("the browser took the row");
        macro_bar_on_one(&mut app, "greet");
        app.handle_macro_bar_key(key(KeyCode::Enter));
        assert!(
            app.status
                .text()
                .contains("Chrome is driving this terminal"),
            "{}",
            app.status.text()
        );
        assert_macro_as_a_chip(&app, "macro elsewhere");

        // 5. The terminal's write queue is full: a program that reads nothing
        // fills it for good once a wait frees no room in it.
        let mut app = test_app(default_bindings());
        let client = PtyClient::spawn(
            "sh",
            &[
                "-c".to_string(),
                "stty raw -echo; printf '\\033[?2004hready'; while :; do sleep 1; done".to_string(),
            ],
            std::path::Path::new("."),
            5,
            80,
            100,
        )
        .expect("spawn a program that reads nothing");
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(10);
        while !client.has_bracketed_paste() {
            assert!(
                std::time::Instant::now() < deadline,
                "the program never said ready"
            );
            std::thread::sleep(std::time::Duration::from_millis(5));
        }
        loop {
            assert!(
                std::time::Instant::now() < deadline,
                "the program's write queue never stayed full"
            );
            while client.enqueue_bytes(b"q") {}
            std::thread::sleep(std::time::Duration::from_millis(50));
            if !client.enqueue_bytes(b"q") {
                break;
            }
        }
        app.engine.providers.insert(
            TabId::new(app.engine.sessions[0].slot_tab_id().to_string()),
            client,
        );
        macro_bar_on_one(&mut app, "greet");
        app.handle_macro_bar_key(key(KeyCode::Enter));
        assert!(
            app.status.text().contains("write queue is full"),
            "{}",
            app.status.text()
        );
        assert_macro_as_a_chip(&app, "macro dropped");
    }

    /// The macro editor's two refusals name the macro as a chip.
    #[test]
    fn macro_editor_refusals_draw_the_macro_as_a_chip() {
        // 1. The macro has no text yet.
        let mut app = app_with_two_macros();
        open_macro_editor_on_body(&mut app);
        if let PromptState::EditMacros {
            editing: Some(state),
            ..
        } = &mut app.prompt
        {
            state.text_input.set_text(String::new());
        }
        app.save_macro_edit();
        assert!(
            status_chip_names(&app, "macro with no text").contains(&"greet".to_string()),
            "{}",
            app.status.text()
        );

        // 2. The name another macro already uses.
        let mut app = app_with_two_macros();
        open_macro_editor(&mut app);
        if let PromptState::EditMacros {
            editing: Some(state),
            ..
        } = &mut app.prompt
        {
            state.name_input.set_text("farewell".to_string());
        }
        app.save_macro_edit();
        assert!(
            status_chip_names(&app, "macro name in use").contains(&"farewell".to_string()),
            "{}",
            app.status.text()
        );
    }

    /// A macro delete the config write refused says the macro is gone for this
    /// session and the save failed, not that it somehow stayed active.
    #[test]
    fn a_macro_delete_the_config_refuses_says_the_macro_is_gone_but_unsaved() {
        let mut app = app_with_two_macros();
        let config_path = app.engine.paths.config_path.clone();
        let _ = std::fs::remove_file(&config_path);
        std::fs::create_dir(&config_path).expect("a folder in the config's place");
        app.prompt = PromptState::EditMacros {
            entries: vec![(
                "greet".to_string(),
                "hello".to_string(),
                crate::config::MacroSurface::Agent,
            )],
            selected: 0,
            editing: None,
            pending_delete: Some(crate::app::PendingMacroDelete {
                name: "greet".to_string(),
                focus: ConfirmFocus::Confirm,
            }),
        };
        app.resolve_confirm_delete_macro(ConfirmAnswer::Confirm);
        assert_eq!(app.status.tone(), crate::statusline::StatusTone::Error);
        let text = app.status.text();
        assert!(
            text.contains("is removed for this session"),
            "the sentence must say the macro is gone: {text}"
        );
        assert!(
            text.contains("saving to config failed"),
            "the sentence must say the save failed: {text}"
        );
        assert!(
            !text.contains("active this session"),
            "the macro is not active anywhere: {text}"
        );
        let cause = text
            .split_once("saving to config failed: ")
            .expect("the cause follows the colon")
            .1;
        assert!(
            cause.contains("config.toml"),
            "the sentence keeps the cause the save reported: {text}"
        );
    }

    const CONFIGURE_MODALS: [&str; 3] = [
        "ConfigureStartupCommand",
        "ConfigureProjectEnv",
        "ConfigureGlobalEnv",
    ];

    /// The body text every configure modal is seeded with, chosen so it parses
    /// as a valid environment block AND as a startup command.
    const CONFIGURE_BODY: &str = "KEY=value";

    /// One of the three configure modals, in the state opening it produces.
    fn configure_prompt(which: &str, project_id: &str, text: &str) -> PromptState {
        let field = |lines: usize| TextInput::with_text(text.to_string()).with_multiline(lines);
        match which {
            "ConfigureStartupCommand" => PromptState::ConfigureStartupCommand {
                return_to: None,
                project_id: project_id.to_string(),
                project_name: "demo".to_string(),
                input: field(6),
                focus: ConfigureFieldFocus::Input,
            },
            "ConfigureProjectEnv" => PromptState::ConfigureProjectEnv {
                return_to: None,
                project_id: project_id.to_string(),
                project_name: "demo".to_string(),
                opened: std::collections::BTreeMap::new(),
                input: field(8),
                focus: ConfigureFieldFocus::Input,
            },
            "ConfigureGlobalEnv" => PromptState::ConfigureGlobalEnv {
                project_name: "All projects".to_string(),
                input: field(8),
                focus: ConfigureFieldFocus::Input,
            },
            other => panic!("unknown configure modal {other}"),
        }
    }

    /// Whether the modal attempted to write anything. The three modals persist
    /// through different paths, so the observation differs per modal; what the
    /// reachability test cares about is only "did a write happen".
    fn configure_wrote(app: &App, which: &str) -> bool {
        match which {
            "ConfigureGlobalEnv" => !app.engine.config.env.is_empty(),
            _ => !app.pending_persist_ops.is_empty(),
        }
    }

    /// Render a real frame so the configure modal publishes its true hit rects.
    fn configure_modal_rects(app: &mut App) -> (Rect, Rect, Rect) {
        use ratatui::Terminal;
        use ratatui::backend::TestBackend;

        let mut terminal = Terminal::new(TestBackend::new(120, 40)).expect("terminal");
        terminal
            .draw(|frame| app.render(frame))
            .expect("render frame");
        match app.overlay_layout.active {
            OverlayMouseLayout::ConfigureStartupCommand {
                input,
                cancel_button,
                save_button,
            } => (input, cancel_button, save_button),
            other => panic!("expected the configure modal layout, got {other:?}"),
        }
    }

    fn app_with_two_macros() -> App {
        let mut app = test_app(default_bindings());
        app.engine.config.macros.entries.insert(
            "greet".to_string(),
            crate::config::MacroEntry {
                text: "hello".to_string(),
                surface: crate::config::MacroSurface::Agent,
            },
        );
        app.engine.config.macros.entries.insert(
            "farewell".to_string(),
            crate::config::MacroEntry {
                text: "goodbye".to_string(),
                surface: crate::config::MacroSurface::Agent,
            },
        );
        app.open_edit_macros();
        app
    }

    fn app_with_two_macros_bound(bindings: RuntimeBindings) -> App {
        let mut app = test_app(bindings);
        app.engine.config.macros.entries.insert(
            "greet".to_string(),
            crate::config::MacroEntry {
                text: "hello".to_string(),
                surface: crate::config::MacroSurface::Agent,
            },
        );
        app.engine.config.macros.entries.insert(
            "farewell".to_string(),
            crate::config::MacroEntry {
                text: "goodbye".to_string(),
                surface: crate::config::MacroSurface::Agent,
            },
        );
        app.open_edit_macros();
        app
    }

    fn macro_list_selected(app: &App) -> usize {
        match &app.prompt {
            PromptState::EditMacros { selected, .. } => *selected,
            other => panic!("expected the macro list, got {other:?}"),
        }
    }

    /// Open the macro editor on the selected macro and put the body under the
    /// cursor, ready to type into.
    fn open_macro_editor_on_body(app: &mut App) {
        app.handle_key(KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE))
            .expect("open the editor on the selected macro");
        app.handle_key(KeyEvent::new(KeyCode::Tab, KeyModifiers::NONE))
            .expect("move focus to the body");
        let engage = app
            .bindings
            .first_key_reaching(Action::EngageCommitInput, |_| true)
            .expect("an engage binding");
        app.handle_key(press(engage)).expect("engage the body");
    }

    /// The text stored in config for a macro, or `None` when it is absent.
    fn macro_text(app: &App, name: &str) -> Option<String> {
        app.engine
            .config
            .macros
            .entries
            .get(name)
            .map(|entry| entry.text.clone())
    }

    /// Point focus at `focus` without going through the keyboard, so a test can
    /// start from any control.
    fn set_macro_focus(app: &mut App, focus: MacroEditFocus) {
        match &mut app.prompt {
            PromptState::EditMacros {
                editing: Some(state),
                ..
            } => state.focus = focus,
            other => panic!("expected an open macro editor, got {other:?}"),
        }
    }

    /// Open the editor on the selected macro, leaving focus where it lands.
    fn open_macro_editor(app: &mut App) {
        app.handle_key(KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE))
            .expect("open the editor on the selected macro");
    }

    fn macro_editing_is_open(app: &App) -> bool {
        matches!(
            &app.prompt,
            PromptState::EditMacros {
                editing: Some(_),
                ..
            }
        )
    }

    /// Render a real frame so the macro editor publishes its true hit rects.
    fn render_macro_editor(app: &mut App) -> super::super::OverlayMouseLayout {
        use ratatui::Terminal;
        use ratatui::backend::TestBackend;

        let mut terminal = Terminal::new(TestBackend::new(120, 40)).expect("terminal");
        terminal
            .draw(|frame| app.render(frame))
            .expect("render frame");
        app.overlay_layout.active
    }

    fn macro_editor_rects(app: &mut App) -> (Rect, Rect, [Rect; 3], Rect, Rect) {
        match render_macro_editor(app) {
            OverlayMouseLayout::EditMacros {
                name_input,
                text_input,
                surface_options,
                cancel_button,
                save_button,
            } => (
                name_input,
                text_input,
                surface_options,
                cancel_button,
                save_button,
            ),
            other => panic!("expected the macro editor layout, got {other:?}"),
        }
    }

    fn click_at(app: &mut App, rect: Rect) {
        let (x, y) = (rect.x + rect.width / 2, rect.y + rect.height / 2);
        app.handle_mouse(mouse(MouseEventKind::Down(MouseButton::Left), x, y));
        app.handle_mouse(mouse(MouseEventKind::Up(MouseButton::Left), x, y));
    }

    /// Shared fixture for the minimized macro-bar tests: a live `cat -v` PTY
    /// under the session-slot tab, center focused, WINDOWED (no fullscreen
    /// overlay, no interactive input target), one agent-surface macro.
    fn minimized_typeable_app_with_macro() -> crate::app::App {
        let mut app = test_app(default_bindings());
        let slot_tab = app.engine.sessions[0].slot_tab_id().to_string();
        let client = PtyClient::spawn(
            "sh",
            &["-c".to_string(), "stty raw -echo; exec cat -v".to_string()],
            std::path::Path::new("."),
            5,
            80,
            100,
        )
        .expect("spawn pty");
        app.engine
            .providers
            .insert(TabId::new(slot_tab.clone()), client);
        app.focus = FocusPane::Center;
        app.center_mode = CenterMode::Agent;
        app.session_surface = crate::model::SessionSurface::Agent;
        app.input_target = InputTarget::None;
        app.fullscreen_overlay = FullscreenOverlay::None;
        app.engine.config.macros.entries.insert(
            "greet".to_string(),
            crate::config::MacroEntry {
                text: "hello-macro".to_string(),
                surface: crate::config::MacroSurface::Agent,
            },
        );
        // Give the shell a moment to enter raw mode and exec cat.
        std::thread::sleep(std::time::Duration::from_millis(250));
        assert!(app.center_typeable(), "fixture must start typeable");
        app
    }

    /// A macro-editor fixture with a filled name and body, focused where asked.
    fn macro_editor_with_focus(focus: MacroEditFocus) -> App {
        let mut app = test_app(default_bindings());
        app.prompt = PromptState::EditMacros {
            entries: vec![(
                "greet".to_string(),
                "body".to_string(),
                crate::config::MacroSurface::Both,
            )],
            selected: 0,
            editing: Some(MacroEditState {
                id: Some("greet".to_string()),
                name_input: TextInput::with_text("greet".to_string()),
                text_input: TextInput::with_text("body".to_string()).with_multiline(8),
                surface: crate::config::MacroSurface::Both,
                focus,
            }),
            pending_delete: None,
        };
        app
    }

    fn macro_editor_body(app: &App) -> String {
        match &app.prompt {
            PromptState::EditMacros {
                editing: Some(state),
                ..
            } => state.text_input.text.clone(),
            other => panic!("expected the macro editor, got {other:?}"),
        }
    }

    /// Put one macro in the config and open the macro bar on it.
    fn macro_bar_on_one(app: &mut App, name: &str) {
        app.engine.config.macros.entries.clear();
        app.engine.config.macros.entries.insert(
            name.to_string(),
            crate::config::MacroEntry {
                text: "hello".to_string(),
                surface: crate::config::MacroSurface::Agent,
            },
        );
        app.input_target = InputTarget::Agent;
        app.session_surface = SessionSurface::Agent;
        app.macro_bar = Some(MacroBarState {
            input: TextInput::new(),
            selected: 0,
            previous_input_target: InputTarget::Agent,
        });
    }

    /// Assert the macro bar's sentence names "greet" as a chip.
    fn assert_macro_as_a_chip(app: &App, context: &str) {
        assert!(
            status_chip_names(app, context).contains(&"greet".to_string()),
            "{context}: {}",
            app.status.text()
        );
    }
    /// Drive the macro editor the way a user does: open a new macro, type the
    /// name, move focus to the body, engage it, type, leave edit mode, confirm.
    fn add_macro_through_the_editor(app: &mut App, name: &str, text: &str) {
        app.handle_key(key(KeyCode::Char('n')))
            .expect("open new macro editor");
        type_chars(app, name);
        app.handle_key(key(KeyCode::Tab))
            .expect("move focus to the body");
        let engage = app
            .bindings
            .first_key_reaching(Action::EngageCommitInput, |_| true)
            .expect("an engage binding");
        app.handle_key(press(engage)).expect("engage the body");
        type_chars(app, text);
        app.handle_key(key(KeyCode::Esc)).expect("leave edit mode");
        // The confirm key ENGAGES the unengaged body rather than saving from it,
        // so the save has to come from the Save button.
        for _ in 0..MACRO_FOCUS_ORDER.len() {
            if macro_focus(app) == MacroEditFocus::Save {
                break;
            }
            app.handle_key(key(KeyCode::Tab)).expect("focus forward");
        }
        app.handle_key(key(KeyCode::Enter)).expect("save");
    }

    #[test]
    fn macro_add_two_both_survive_flush_to_disk() {
        // The config snapshot passed to save_eager is built from the CURRENT
        // in-memory macros (not a pre-edit clone), so adding A then B must
        // result in BOTH A and B on disk after a flush.
        let mut app = test_app(default_bindings());
        let config_path = app.engine.paths.config_path.clone();
        app.open_edit_macros();

        // Add macro A --------------------------------------------------
        add_macro_through_the_editor(&mut app, "alpha", "Hello A");
        assert!(
            app.engine.config.macros.entries.contains_key("alpha"),
            "macro A must be in config after save"
        );

        // Add macro B --------------------------------------------------
        add_macro_through_the_editor(&mut app, "bravo", "Hello B");
        assert!(
            app.engine.config.macros.entries.contains_key("bravo"),
            "macro B must be in config after save"
        );

        // Flush and check both macros are on disk ----------------------
        app.engine.config_writer.flush();
        let disk = std::fs::read_to_string(&config_path).expect("read config after flush");
        assert!(
            disk.contains("alpha"),
            "macro A (alpha) must appear on disk after flush, got:\n{disk}"
        );
        assert!(
            disk.contains("bravo"),
            "macro B (bravo) must appear on disk after flush, got:\n{disk}"
        );
    }

    // ══════════════════════════════════════════════════════════════════════
    // `ClearTextField` is a binding, not a hardcoded chord: the hint bars name
    // it through `Action::ClearTextField` and the key handlers resolve it
    // through the bindings.
    // ══════════════════════════════════════════════════════════════════════

    #[test]
    fn clearing_a_full_text_field_follows_its_binding() {
        let bindings = bindings_with_overrides(&[(Action::ClearTextField, &["ctrl-u"])]);
        let mut app = test_app(bindings);
        app.prompt = PromptState::ConfigureStartupCommand {
            return_to: None,
            project_id: "project-1".to_string(),
            project_name: "demo".to_string(),
            input: TextInput::with_text("npm install".to_string()).with_multiline(6),
            focus: ConfigureFieldFocus::default(),
        };
        app.handle_key(KeyEvent::new(KeyCode::Char('u'), KeyModifiers::CONTROL))
            .expect("handle rebound clear");
        let PromptState::ConfigureStartupCommand { ref input, .. } = app.prompt else {
            panic!("prompt changed");
        };
        assert!(
            input.text.is_empty(),
            "the rebound clear key must empty the field, got {:?}",
            input.text
        );
    }
}
