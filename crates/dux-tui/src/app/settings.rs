//! Provider, theme, Tailscale, config-reload and view toggles: the pickers'
//! keys and rows, and what each toggle writes into the configuration.

use super::components::{FocusStep, next_focus};
use super::modal::focus_move_step;
use super::{
    App, ConfigReloadFailedFocus, ConfirmAnswer, FocusPane, MouseClickTarget, PromptState,
};
use crate::keybindings::{Action, BindingScope};
use crossterm::event::{KeyCode, KeyEvent};
use dux_core::engine::Command;

/// Which of the three provider pickers is open. They differ only in which
/// `apply_*` the confirm key reaches.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum ProviderPickerKind {
    Agent,
    GlobalDefault,
    ProjectDefault,
}

/// The open provider picker, or `None` when the open modal is something else.
pub(super) fn provider_picker_kind(prompt: &PromptState) -> Option<ProviderPickerKind> {
    match prompt {
        PromptState::ChangeAgentProvider(_) => Some(ProviderPickerKind::Agent),
        PromptState::ChangeDefaultProvider(_) => Some(ProviderPickerKind::GlobalDefault),
        PromptState::ChangeProjectDefaultProvider(_) => Some(ProviderPickerKind::ProjectDefault),
        _ => None,
    }
}

impl App {
    /// Close whichever provider picker is open. The project one steps back to
    /// the action list it was opened from.
    pub(super) fn close_provider_picker(&mut self) {
        let return_to = match &mut self.prompt {
            PromptState::ChangeProjectDefaultProvider(prompt) => prompt.return_to.take(),
            _ => None,
        };
        self.prompt = PromptState::None;
        // The picker's instruction goes with the picker.
        self.clear_prompt_hint();
        self.return_to_project_actions(return_to);
    }

    pub(super) fn handle_set_tailscale_mode_prompt_key(&mut self, key: KeyEvent) -> Option<bool> {
        let PromptState::SetTailscaleMode(prompt) = &mut self.prompt else {
            return None;
        };
        let palette_action = self.bindings.lookup(&key, BindingScope::Palette);
        let dialog_action = self.bindings.lookup(&key, BindingScope::Dialog);
        match palette_action.or(dialog_action) {
            Some(Action::CloseOverlay) => {
                self.prompt = PromptState::None;
                // The picker's instruction goes with the picker, so this cancel message
                // takes the line instead of queueing behind a sentence about a closed modal.
                self.clear_prompt_hint();
                self.set_info(
                    "Left the Tailscale mode as it was; config.toml is untouched.".to_string(),
                );
            }
            Some(Action::MoveDown) if prompt.selected + 1 < prompt.options.len() => {
                prompt.selected += 1;
            }
            Some(Action::MoveUp) if prompt.selected > 0 => prompt.selected -= 1,
            Some(Action::Confirm) => self.apply_set_tailscale_mode(),
            _ => {}
        }
        Some(false)
    }

    pub(super) fn handle_change_theme_prompt_key(
        &mut self,
        key: KeyEvent,
    ) -> std::option::Option<bool> {
        let PromptState::ChangeTheme(prompt) = &mut self.prompt else {
            return None;
        };
        let action = self
            .bindings
            .lookup(&key, BindingScope::Palette)
            .or_else(|| self.bindings.lookup(&key, BindingScope::Dialog));
        if matches!(action, Some(Action::CloseOverlay)) {
            self.cancel_change_theme();
            return Some(false);
        }
        let moved = match action {
            Some(Action::MoveDown) if prompt.selected + 1 < prompt.options.len() => {
                prompt.selected += 1;
                true
            }
            Some(Action::MoveUp) if prompt.selected > 0 => {
                prompt.selected -= 1;
                true
            }
            Some(Action::Confirm) => {
                self.apply_change_theme();
                false
            }
            _ => false,
        };
        if moved {
            self.preview_change_theme_selection();
        }
        Some(false)
    }

    pub(super) fn handle_config_reload_failed_prompt_key(&mut self, key: KeyEvent) -> Option<bool> {
        if !matches!(self.prompt, PromptState::ConfigReloadFailed { .. }) {
            return None;
        }
        if self.scroll_error_dialog_for(&key) {
            return Some(false);
        }
        let action = self.bindings.lookup(&key, BindingScope::Dialog);
        if matches!(action, Some(Action::CloseOverlay)) {
            return Some(self.resolve_config_reload_failed(ConfirmAnswer::Cancel));
        }
        let PromptState::ConfigReloadFailed {
            recover_old_config,
            focus,
            ..
        } = &mut self.prompt
        else {
            return Some(false);
        };
        if matches!(action, Some(Action::ToggleSelection)) {
            let ring = [
                (ConfigReloadFailedFocus::Close, true),
                (ConfigReloadFailedFocus::Apply, true),
                (ConfigReloadFailedFocus::Checkbox, true),
            ];
            *focus = next_focus(&ring, *focus, focus_move_step(key));
            return Some(false);
        }
        if matches!(action, Some(Action::Confirm)) || key.code == KeyCode::Char(' ') {
            match *focus {
                ConfigReloadFailedFocus::Checkbox => *recover_old_config = !*recover_old_config,
                ConfigReloadFailedFocus::Close => {
                    return Some(self.resolve_config_reload_failed(ConfirmAnswer::Cancel));
                }
                ConfigReloadFailedFocus::Apply => {
                    return Some(self.resolve_config_reload_failed(ConfirmAnswer::Confirm));
                }
            }
        }
        Some(false)
    }

    /// The one handler behind all three provider pickers: vertical keys move a
    /// selection, close cancels, and confirm picks, differing by one call.
    pub(super) fn handle_provider_picker_key(
        &mut self,
        key: KeyEvent,
        which: ProviderPickerKind,
    ) -> bool {
        let action = self
            .bindings
            .lookup(&key, BindingScope::Palette)
            .or_else(|| self.bindings.lookup(&key, BindingScope::Dialog));
        match action {
            Some(Action::CloseOverlay) => self.close_provider_picker(),
            Some(Action::MoveDown) => self.move_provider_picker_selection(FocusStep::Forward),
            Some(Action::MoveUp) => self.move_provider_picker_selection(FocusStep::Backward),
            Some(Action::Confirm) => match which {
                ProviderPickerKind::Agent => self.apply_change_agent_provider(),
                ProviderPickerKind::GlobalDefault => self.apply_change_default_provider(),
                ProviderPickerKind::ProjectDefault => self.apply_change_project_default_provider(),
            },
            _ => {}
        }
        false
    }

    /// Step the open provider picker's selection cursor, clamped at both ends.
    fn move_provider_picker_selection(&mut self, direction: FocusStep) {
        let (selected, len) = match &mut self.prompt {
            PromptState::ChangeAgentProvider(prompt) => {
                let len = prompt.options.len();
                (&mut prompt.selected, len)
            }
            PromptState::ChangeDefaultProvider(prompt) => {
                let len = prompt.options.len();
                (&mut prompt.selected, len)
            }
            PromptState::ChangeProjectDefaultProvider(prompt) => {
                let len = prompt.options.len();
                (&mut prompt.selected, len)
            }
            _ => return,
        };
        if direction == FocusStep::Forward {
            if *selected + 1 < len {
                *selected += 1;
            }
        } else if *selected > 0 {
            *selected -= 1;
        }
    }

    fn set_change_agent_provider_selection(&mut self, index: usize) {
        let count = match &self.prompt {
            PromptState::ChangeAgentProvider(prompt) => prompt.options.len(),
            _ => 0,
        };
        if count == 0 {
            return;
        }
        if let PromptState::ChangeAgentProvider(prompt) = &mut self.prompt {
            prompt.selected = index.min(count.saturating_sub(1));
        }
    }

    fn set_change_default_provider_selection(&mut self, index: usize) {
        let count = match &self.prompt {
            PromptState::ChangeDefaultProvider(prompt) => prompt.options.len(),
            _ => 0,
        };
        if count == 0 {
            return;
        }
        if let PromptState::ChangeDefaultProvider(prompt) = &mut self.prompt {
            prompt.selected = index.min(count.saturating_sub(1));
        }
    }

    fn set_change_project_default_provider_selection(&mut self, index: usize) {
        let count = match &self.prompt {
            PromptState::ChangeProjectDefaultProvider(prompt) => prompt.options.len(),
            _ => 0,
        };
        if count == 0 {
            return;
        }
        if let PromptState::ChangeProjectDefaultProvider(prompt) = &mut self.prompt {
            prompt.selected = index.min(count.saturating_sub(1));
        }
    }

    pub(super) fn click_tailscale_mode_item(&mut self, index: usize) {
        let double_click = self.register_mouse_click(MouseClickTarget::CommandPalette, Some(index));
        if let PromptState::SetTailscaleMode(prompt) = &mut self.prompt
            && index < prompt.options.len()
        {
            prompt.selected = index;
        }
        if double_click {
            self.apply_set_tailscale_mode();
        }
    }

    pub(super) fn click_theme_item(&mut self, index: usize) {
        let double_click = self.register_mouse_click(MouseClickTarget::CommandPalette, Some(index));
        let mut moved = false;
        if let PromptState::ChangeTheme(prompt) = &mut self.prompt
            && index < prompt.options.len()
            && prompt.selected != index
        {
            prompt.selected = index;
            moved = true;
        }
        if moved {
            self.preview_change_theme_selection();
        }
        if double_click {
            self.apply_change_theme();
        }
    }

    pub(super) fn click_agent_provider_item(&mut self, index: usize) {
        let double_click = self.register_mouse_click(MouseClickTarget::CommandPalette, Some(index));
        self.set_change_agent_provider_selection(index);
        if double_click {
            self.apply_change_agent_provider();
        }
    }

    pub(super) fn click_default_provider_item(&mut self, index: usize) {
        let double_click = self.register_mouse_click(MouseClickTarget::CommandPalette, Some(index));
        self.set_change_default_provider_selection(index);
        if double_click {
            self.apply_change_default_provider();
        }
    }

    pub(super) fn click_project_default_provider_item(&mut self, index: usize) {
        let double_click = self.register_mouse_click(MouseClickTarget::CommandPalette, Some(index));
        self.set_change_project_default_provider_selection(index);
        if double_click {
            self.apply_change_project_default_provider();
        }
    }

    pub(super) fn resolve_config_reload_failed(&mut self, answer: ConfirmAnswer) -> bool {
        let recover = matches!(
            &self.prompt,
            PromptState::ConfigReloadFailed {
                recover_old_config: true,
                ..
            }
        );
        if answer == ConfirmAnswer::Confirm && !recover {
            self.set_info("Check \"Recover last working config\" before restoring config.toml.");
            return false;
        }
        self.prompt = PromptState::None;
        if answer == ConfirmAnswer::Confirm && recover {
            // RecoverConfig writes synchronously and returns a final status, so
            // it is surfaced directly with no trailing Busy to clear.
            match self.engine.apply(Command::RecoverConfig) {
                Ok(reaction) => {
                    self.apply_reaction(reaction);
                }
                Err(err) => {
                    self.set_error(format!("Could not start config recovery: {err:#}"));
                }
            }
        }
        false
    }

    /// Toggle the Changes pane and persist the new visibility to `config.toml`, the
    /// same lazy write `persist_pane_widths` makes, so the choice survives a restart.
    pub(crate) fn toggle_git_pane_removed(&mut self) {
        self.panes.right_hidden = !self.panes.right_hidden;
        if self.panes.right_hidden && self.focus == FocusPane::Files {
            self.focus = FocusPane::Center;
        }
        self.sync_changes_pane_visibility();
        self.engine.config.ui.show_changes_pane = !self.panes.right_hidden;
        self.engine
            .config_writer
            .save_lazy(self.engine.config.clone());
        self.notify_companion(&dux_core::engine::EventReaction::SettingsChanged);
    }

    /// Flip `ui.always_show_tab_strip` and persist it to `config.toml`, as the
    /// web's Preferences row does through the settings patch.
    pub(crate) fn toggle_always_show_tab_strip(&mut self) {
        let next = !self.engine.config.ui.always_show_tab_strip;
        self.engine.config.ui.always_show_tab_strip = next;
        self.engine
            .config_writer
            .save_lazy(self.engine.config.clone());
        self.notify_companion(&dux_core::engine::EventReaction::SettingsChanged);
        let state = if next { "enabled" } else { "disabled" };
        let palette_key = self.bindings.label_for(Action::OpenPalette);
        self.set_ui_hint(format!(
            "Always-show tab strip {state}. Press {palette_key} to open the palette and toggle back."
        ));
    }

    /// Flip `ui.nerd_font_icons` and persist it; the next frame already draws the
    /// other icon set, since nothing caches the glyphs.
    pub(crate) fn toggle_nerd_font_icons(&mut self) {
        let next = !self.engine.config.ui.nerd_font_icons;
        self.engine.config.ui.nerd_font_icons = next;
        self.engine
            .config_writer
            .save_lazy(self.engine.config.clone());
        self.notify_companion(&dux_core::engine::EventReaction::SettingsChanged);
        let palette_key = self.bindings.label_for(Action::OpenPalette);
        let message = if next {
            format!(
                "Nerd Font icons enabled and saved to config.toml. They need a Nerd Font set as your terminal's font; if you see empty boxes, press {palette_key} and run toggle-nerd-font-icons to go back to the plain icons."
            )
        } else {
            format!(
                "Nerd Font icons disabled and saved to config.toml; the plain icons are back. Press {palette_key} and run toggle-nerd-font-icons to switch again."
            )
        };
        self.set_info(message);
    }

    /// Flip `ui.tab_reaches_agent` and persist it; every reader consults
    /// `engine.config` live, so the next keystroke routes the new way.
    pub(crate) fn toggle_tab_reaches_agent(&mut self) {
        let next = !self.engine.config.ui.tab_reaches_agent;
        self.engine.config.ui.tab_reaches_agent = next;
        self.engine
            .config_writer
            .save_lazy(self.engine.config.clone());
        self.notify_companion(&dux_core::engine::EventReaction::SettingsChanged);
        let palette_key = self.bindings.label_for(Action::OpenPalette);
        if !next {
            self.set_ui_hint(format!(
                "Tab moves between panes again. Press {palette_key} to open the palette and toggle back."
            ));
            return;
        }
        // The keys named here must still reach dux from the pane the message is
        // about: `label_for` hands back Tab, the key this toggle just gave away.
        let next_pane = self
            .bindings
            .label_for_typeable_center(Action::FocusNext, crate::keybindings::TabKey::ReachesAgent);
        let prev_pane = self
            .bindings
            .label_for_typeable_center(Action::FocusPrev, crate::keybindings::TabKey::ReachesAgent);
        let handed_over = "Tab and Shift-Tab now reach the agent in the center pane.";
        match (next_pane, prev_pane) {
            (Some(next_pane), Some(prev_pane)) => self.set_ui_hint(format!(
                "{handed_over} Use {next_pane} and {prev_pane} to move between panes. Press {palette_key} to open the palette and toggle back."
            )),
            (Some(only), None) | (None, Some(only)) => self.set_ui_hint(format!(
                "{handed_over} Use {only} to move between panes. Press {palette_key} to open the palette and toggle back."
            )),
            (None, None) => {
                let advice = crate::keybindings::NO_PANE_CHORD_ADVICE;
                self.set_ui_hint_warning(format!(
                    "{handed_over} But {advice} Press {palette_key} to open the palette and toggle back."
                ));
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::app::test_support::*;
    use crate::app::{LeftItem, OverlayMouseLayout, WorkerEvent};
    use crate::config::{Config, ProjectConfig};
    use crate::keybindings::RuntimeBindings;
    use crate::model::{AgentSession, Project, ProjectBranchStatus, ProviderKind, SessionStatus};
    use crate::numeric::usize_to_u16_wrapping;
    use crate::pty::PtyClient;
    use chrono::Utc;
    use crossterm::event::{KeyCode, KeyModifiers, MouseButton, MouseEventKind};
    use dux_core::ids::{TabId, TabIdRef};
    use ratatui::layout::Rect;
    use std::collections::BTreeMap;

    #[test]
    fn reload_config_command_applies_valid_config_immediately_after_worker_completes() {
        let mut app = test_app(default_bindings());
        let mut config = Config::default();
        config.ui.right_width_pct = 37;
        config.ui.show_diff_line_numbers = true;
        let bindings = RuntimeBindings::from_keys_config(&config.keys);
        std::fs::write(
            &app.engine.paths.config_path,
            crate::config::render_config_with(&config, &bindings),
        )
        .expect("write valid config");

        app.execute_command("reload-config")
            .expect("start reload config");
        assert_eq!(app.status.tone(), crate::statusline::StatusTone::Busy);
        assert_eq!(app.status.message(), "Reloading config.toml.");

        drain_until(&mut app, "reloaded config width 37", |app| {
            app.engine.config.ui.right_width_pct == 37
        });

        assert_eq!(app.right_width_pct, 37);
        assert!(app.view_prefs.show_diff_line_numbers);
        assert!(matches!(app.prompt, PromptState::None));
        assert_eq!(
            app.status.message(),
            "Configuration reloaded. New settings are active now."
        );
    }

    /// The reload worker hands back the projects it built and saved, and the
    /// apply adopts them as they are: the UI thread does not read the session
    /// database, git or the config file for them again.
    #[test]
    fn an_applied_reload_adopts_the_projects_its_worker_built() {
        let mut app = test_app(default_bindings());
        let mut built = app.engine.projects[0].clone();
        built.name = "built-on-the-worker".to_string();
        // The reload started with the projects as they are now.
        app.engine.reloaded_projects = Some(dux_core::engine::ReloadProjects {
            at_start: app.engine.projects.clone(),
            built: None,
            silent: Vec::new(),
        });
        app.engine
            .worker_tx
            .send(WorkerEvent::ConfigReloadReady(Box::new(Ok(
                dux_core::worker::ReloadedConfig {
                    config: app.engine.config.clone(),
                    projects: Some(vec![built]),
                    silent_projects: Vec::new(),
                },
            ))))
            .expect("queue the reload");

        drain_until(&mut app, "reloaded worker-built project", |app| {
            app.engine
                .projects
                .first()
                .is_some_and(|project| project.name == "built-on-the-worker")
        });

        let names: Vec<&str> = app
            .engine
            .projects
            .iter()
            .map(|p| p.name.as_str())
            .collect();
        assert_eq!(names, ["built-on-the-worker"]);
    }

    #[test]
    fn reload_config_command_keeps_current_config_and_opens_modal_on_validation_error() {
        let mut app = test_app(default_bindings());
        app.engine.config.ui.right_width_pct = 41;
        std::fs::write(
            &app.engine.paths.config_path,
            r#"
[keys]
show_terminal_keys = true
not_a_real_action = ["x"]
"#,
        )
        .expect("write invalid config");

        app.execute_command("reload-config")
            .expect("start reload config");
        assert_eq!(app.status.tone(), crate::statusline::StatusTone::Busy);

        drain_until(&mut app, "config reload failure modal", |app| {
            matches!(app.prompt, PromptState::ConfigReloadFailed { .. })
        });

        assert_eq!(app.engine.config.ui.right_width_pct, 41);
        assert_eq!(
            app.status.message(),
            "Config reload failed. Review the modal before retrying."
        );
        match &app.prompt {
            PromptState::ConfigReloadFailed {
                error,
                recover_old_config,
                focus,
                scroll,
            } => {
                assert!(error.contains("unknown action"));
                assert_eq!(*scroll, 0, "a freshly opened dialog starts at the top");
                assert!(!recover_old_config);
                assert_eq!(*focus, ConfigReloadFailedFocus::Close);
            }
            other => panic!("expected config reload failure prompt, got {other:?}"),
        }
    }

    /// A reload that meets an unreadable `[server.auth]` is rejected whole:
    /// the running config, password included, is exactly what it was, and
    /// the failure dialog says why.
    #[test]
    fn reload_config_refuses_a_file_whose_server_auth_cannot_be_read() {
        let running_hash = dux_core::auth::hash_password(&dux_core::auth::Password::new(
            "the running password stays".to_string(),
        ))
        .expect("hash");
        for body in [
            "[server.auth\n",
            "[server.auth]\npassword_hash = \"not a hash\"\n",
            "[server.auth]\nblocked_addresses = 7\n",
        ] {
            let mut app = test_app(default_bindings());
            app.engine.config.ui.right_width_pct = 41;
            app.engine.config.server.auth.password_hash = running_hash.clone();
            let before = app.engine.config.clone();
            std::fs::write(&app.engine.paths.config_path, body).expect("write config");

            app.execute_command("reload-config")
                .expect("start reload config");
            drain_until(&mut app, "config reload failure modal", |app| {
                matches!(app.prompt, PromptState::ConfigReloadFailed { .. })
            });

            assert_eq!(app.engine.config, before, "{body:?}: nothing changed");
            match &app.prompt {
                PromptState::ConfigReloadFailed { error, .. } => {
                    assert!(error.contains("server.auth"), "{body:?}: {error}");
                }
                other => panic!("expected the reload failure prompt, got {other:?}"),
            }
        }
    }

    /// A `kill -USR1` sent to the running dux after a hand edit; the terminal
    /// UI answers with its ordinary reload, so the change is live at once.
    #[test]
    fn a_sigusr1_runs_the_ordinary_config_reload() {
        dux_core::reload_signal::install().expect("install the handler");
        let mut app = test_app(default_bindings());
        let mut config = Config::default();
        config.ui.right_width_pct = 38;
        let bindings = RuntimeBindings::from_keys_config(&config.keys);
        std::fs::write(
            &app.engine.paths.config_path,
            crate::config::render_config_with(&config, &bindings),
        )
        .expect("write valid config");

        assert!(
            !app.reload_config_on_signal(),
            "nothing to do before a signal"
        );
        // SAFETY: raising a signal whose handler only sets an atomic flag.
        unsafe { libc::raise(libc::SIGUSR1) };
        assert!(app.reload_config_on_signal(), "the signal starts a reload");
        drain_until(&mut app, "SIGUSR1-reloaded config width 38", |app| {
            app.engine.config.ui.right_width_pct == 38
        });
        assert_eq!(app.engine.config.ui.right_width_pct, 38);
        assert!(!app.reload_config_on_signal(), "one signal is one reload");
    }

    /// config.toml deleted while dux runs: a reload is refused whole rather
    /// than reading "no file" as "no password", and the file is not quietly
    /// recreated from defaults either.
    #[test]
    fn reload_config_refuses_a_deleted_config_file() {
        let mut app = test_app(default_bindings());
        app.engine.config.server.auth.password_hash = dux_core::auth::hash_password(
            &dux_core::auth::Password::new("the running password stays".to_string()),
        )
        .expect("hash");
        let before = app.engine.config.clone();
        let _ = std::fs::remove_file(&app.engine.paths.config_path);

        app.execute_command("reload-config")
            .expect("start reload config");
        drain_until(&mut app, "config reload failure modal", |app| {
            matches!(app.prompt, PromptState::ConfigReloadFailed { .. })
        });
        assert_eq!(app.engine.config, before);
        match &app.prompt {
            PromptState::ConfigReloadFailed { error, .. } => {
                assert!(error.contains("no longer exists"), "{error}");
            }
            other => panic!("expected the reload failure prompt, got {other:?}"),
        }
        assert!(!app.engine.paths.config_path.exists(), "not recreated");
    }

    #[test]
    fn a_failed_reload_apply_never_reverts_the_file() {
        let mut app = test_app(default_bindings());
        std::fs::write(
            &app.engine.paths.config_path,
            "[ui]\nleft_width_pct = 20\n\n[env]\nFOO = \"bar\"\n",
        )
        .unwrap();
        app.engine.config = dux_core::config::load_config(&app.engine.paths).unwrap();
        app.engine.retune_after_config_swap();
        std::fs::write(
            &app.engine.paths.config_path,
            "[ui]\nleft_width_pct = 33\nshow_changes_pane = false\n\n[env]\n",
        )
        .unwrap();
        let reloaded = dux_core::config::load_config(&app.engine.paths).unwrap();
        assert!(
            !app.panes.right_hidden,
            "precondition: the changes pane shows"
        );
        rusqlite::Connection::open(&app.engine.paths.sessions_db_path)
            .unwrap()
            .execute("DROP TABLE projects", [])
            .unwrap();

        app.apply_reloaded_config_reaction(reloaded);
        assert_eq!(
            app.engine.config.ui.left_width_pct, 33,
            "the engine keeps the new config though the apply failed"
        );
        assert_eq!(app.left_width_pct, 33, "the view follows the kept config");
        assert!(
            app.panes.right_hidden,
            "every view setting follows the kept config"
        );

        for round in 0..2 {
            let mut memory = app.engine.config.clone();
            memory.ui.copy_on_select = round == 0;
            app.engine.config_writer.save_eager(memory).expect("save");
        }
        let after = std::fs::read_to_string(&app.engine.paths.config_path).unwrap();
        assert!(
            !after.contains("FOO"),
            "the deletion survives two saves:\n{after}"
        );
        assert!(
            after.contains("left_width_pct = 33"),
            "not reverted:\n{after}"
        );
    }

    #[test]
    fn reload_config_applies_a_valid_new_password() {
        let mut app = test_app(default_bindings());
        let mut config = Config::default();
        config.server.auth.password_hash = dux_core::auth::hash_password(
            &dux_core::auth::Password::new("a brand new passphrase here".to_string()),
        )
        .expect("hash");
        let bindings = RuntimeBindings::from_keys_config(&config.keys);
        std::fs::write(
            &app.engine.paths.config_path,
            crate::config::render_config_with(&config, &bindings),
        )
        .expect("write valid config");
        app.execute_command("reload-config")
            .expect("start reload config");
        drain_until(&mut app, "reloaded config password", |app| {
            app.engine.config.server.auth.has_password()
        });
        assert_eq!(app.engine.config.server.auth, config.server.auth);
    }

    #[test]
    fn reload_config_failure_can_recover_last_working_config_file() {
        let mut app = test_app(default_bindings());
        app.engine.config.ui.right_width_pct = 42;
        std::fs::write(&app.engine.paths.config_path, "this is not valid toml")
            .expect("write broken config");
        app.prompt = PromptState::ConfigReloadFailed {
            error: "broken".to_string(),
            recover_old_config: true,
            focus: ConfigReloadFailedFocus::Apply,
            scroll: 0,
        };

        app.resolve_config_reload_failed(ConfirmAnswer::Confirm);
        // RecoverConfig is synchronous: it writes through the engine while
        // holding the quiesce barrier and returns the FINAL status directly.
        // There is no trailing Busy (which would never clear) and nothing to drain.
        // The file was not TOML, so its [server.auth] could not be kept, and
        // the status says the running password setting was written instead.
        assert_eq!(app.status.tone(), crate::statusline::StatusTone::Warning);
        assert!(
            app.status
                .message()
                .starts_with("Restored the last working configuration to config.toml."),
            "{}",
            app.status.message()
        );
        assert!(
            app.status.message().contains("no password"),
            "{}",
            app.status.message()
        );

        assert!(matches!(app.prompt, PromptState::None));
        let recovered =
            std::fs::read_to_string(&app.engine.paths.config_path).expect("read recovered");
        let parsed: Config = toml::from_str(&recovered).expect("parse recovered config");
        assert_eq!(parsed.ui.right_width_pct, 42);
    }

    /// Recovering after a failed reload keeps the file's own `[server.auth]`
    /// when it reads, never the running dux's older one: a password set with
    /// `dux config set` after dux started must survive the recovery.
    #[test]
    fn recovering_keeps_the_files_server_auth_rather_than_the_running_one() {
        let hash = |text: &str| {
            dux_core::auth::hash_password(&dux_core::auth::Password::new(text.to_string()))
                .expect("hash")
        };
        let mut app = test_app(default_bindings());
        app.engine.config.server.auth.password_hash = hash("the password dux started with");
        let newer = hash("the password set afterwards");
        std::fs::write(
            &app.engine.paths.config_path,
            format!(
                "[keys]\nnot_a_real_action = [\"x\"]\n\n[server.auth]\npassword_hash = \"{newer}\"\n"
            ),
        )
        .expect("write config");
        app.prompt = PromptState::ConfigReloadFailed {
            error: "unknown action".to_string(),
            recover_old_config: true,
            focus: ConfigReloadFailedFocus::Apply,
            scroll: 0,
        };
        app.resolve_config_reload_failed(ConfirmAnswer::Confirm);
        let recovered: Config =
            toml::from_str(&std::fs::read_to_string(&app.engine.paths.config_path).expect("read"))
                .expect("parse");
        assert_eq!(recovered.server.auth.password_hash, newer);
        assert!(
            app.status.message().contains("[server.auth] was kept"),
            "{}",
            app.status.message()
        );
    }

    #[test]
    fn name_sort_mode_orders_display_without_mutating_sessions() {
        // The TUI's name sort is a DISPLAY ordering only: setting
        // config.ui.agent_sort = "name" and rebuilding orders left_items()
        // alphabetically while engine.sessions stays in its incoming order.
        let mut app = test_app(default_bindings());
        let now = Utc::now();
        let project_id = app.engine.projects[0].id.clone();
        let project_path = app.engine.projects[0].path.clone();

        app.engine.sessions.clear();
        for name in ["charlie", "alpha", "bravo"] {
            let session = AgentSession {
                id: format!("session-{name}"),
                slot_tab_id: format!("session-{name}-slot"),
                provider: ProviderKind::from_str("codex"),
                title: None,
                started_providers: Vec::new(),
                desired_running: false,
                auto_reopen_enabled: true,
                status: SessionStatus::Active,
                created_at: now,
                updated_at: now,
                last_focused_tab: None,
                workspace: dux_core::model::AgentWorkspace::Managed(
                    dux_core::model::ManagedWorkspace {
                        project_id: project_id.clone(),
                        project_path: Some(project_path.clone()),
                        source_branch: "main".to_string(),
                        branch_name: name.to_string(),
                        initial_branch: name.to_string(),
                        branch_provenance: dux_core::model::BranchProvenance::CreatedByDux,
                        worktree_path: app
                            .engine
                            .paths
                            .worktrees_root
                            .join(name)
                            .display()
                            .to_string(),
                    },
                ),
            };
            app.engine.session_store.upsert_session(&session).unwrap();
            app.engine.sessions.push(session);
        }

        app.engine.config.ui.agent_sort = "name".to_string();
        app.rebuild_left_items();

        // The DISPLAY order (left_items) is alphabetical.
        let displayed: Vec<String> = app
            .left_items()
            .iter()
            .filter_map(|item| match item {
                LeftItem::Session(i) => Some(
                    app.engine.sessions[*i]
                        .branch_name()
                        .expect("managed test session")
                        .to_string(),
                ),
                LeftItem::Terminal(_) | LeftItem::InactiveToggle => None,
            })
            .collect();
        assert_eq!(displayed, vec!["alpha", "bravo", "charlie"]);

        // engine.sessions is UNTOUCHED: still the incoming (charlie, alpha, bravo)
        // order. The TUI never mutates the stored order for a display sort.
        let in_memory: Vec<String> = app
            .engine
            .sessions
            .iter()
            .map(|s| s.branch_name().expect("managed test session").to_string())
            .collect();
        assert_eq!(in_memory, vec!["charlie", "alpha", "bravo"]);
    }

    #[test]
    fn filter_does_not_match_provider_names() {
        // Provider names ("claude", "codex", ...) are far too generic as search
        // terms, so neither the session's provider nor any tab's provider is a
        // searched field: an agent named nothing like "claude" must NOT surface
        // just because a tab runs claude. Pins the removal, in lockstep with
        // the core vector `provider_names_do_not_match` and the web's
        // "does NOT match on provider names".
        let mut app = test_app(default_bindings());
        let now = Utc::now();
        let project_id = app.engine.projects[0].id.clone();
        app.engine.sessions.clear();
        app.engine.sessions.push(filter_test_session(
            "s-codex",
            "codex-agent",
            &project_id,
            now,
        ));
        app.engine.sessions.push(filter_test_session(
            "s-plain",
            "plain-agent",
            &project_id,
            now,
        ));
        // Attach a claude tab to the first agent.
        app.engine.agent_tabs.insert(
            TabId::new("tab-claude"),
            crate::model::AgentTab {
                id: "tab-claude".to_string(),
                session_id: "s-codex".to_string(),
                provider: ProviderKind::from_str("claude"),
                sort_order: 1,
                created_at: now,
            },
        );
        app.rebuild_left_items();

        app.open_agent_filter();
        for c in "claude".chars() {
            app.agent_filter.as_mut().unwrap().insert_char(c);
        }
        app.rebuild_left_items();

        // No hit: the query matched only providers, which are not searched.
        assert_eq!(filtered_branches(&app), Vec::<String>::new());
    }

    #[test]
    fn cycle_agent_sort_advances_through_five_modes_and_writes_config() {
        let mut app = test_app(default_bindings());
        assert_eq!(app.engine.config.ui.agent_sort, "active");

        let expected = ["updated", "created", "name", "name_desc", "active"];
        for want in expected {
            app.cycle_agent_sort();
            assert_eq!(app.engine.config.ui.agent_sort, want);
        }

        // A web-set "manual" restarts the cycle at "active" (the TUI never offers
        // manual).
        app.engine.config.ui.agent_sort = "manual".to_string();
        app.cycle_agent_sort();
        assert_eq!(app.engine.config.ui.agent_sort, "active");
    }

    /// The whole list reorders under the cursor, which is the big and
    /// unmistakable change a confirmation is not owed for.
    #[test]
    fn cycling_the_agent_sort_announces_nothing() {
        let mut app = test_app(default_bindings());
        let before = app.status.most_recent_tui().map(|(_, text)| text);

        app.cycle_agent_sort();

        assert_eq!(app.engine.config.ui.agent_sort, "updated");
        assert_eq!(
            app.status.most_recent_tui().map(|(_, text)| text),
            before,
            "the sort change announced itself"
        );
    }

    #[test]
    fn mouse_down_on_change_theme_row_selects_and_previews_immediately() {
        use ratatui::style::Color;

        let mut app = test_app(default_bindings());
        let themes_dir = app.engine.paths.root.join("themes");
        std::fs::create_dir_all(&themes_dir).expect("themes dir");
        std::fs::write(
            themes_dir.join("z_mouse_preview.toml"),
            r##"[meta]
name = "z_mouse_preview"
author = "tests"
variant = "dark"
description = "mouse preview regression test"

[palette]
white = "#ffffff"
cyan = "#00ffff"

[tokens]
"bg.base" = "#123456"
"bg.panel" = "#1b2b3b"
"text.primary" = "white"
"text.muted" = "#c0c0c0"
"text.dim" = "#707070"
"bg.highlight" = "#234567"
"bg.active" = "#345678"
"accent.primary" = "cyan"
"accent.secondary" = "#ff00ff"
"border.focused" = "cyan"
"border.unfocused" = "#555555"
"success" = "#00ff00"
"error" = "#ff0000"
"warning" = "#ffff00"
"info" = "#00ffff"
"dux.app_bg" = "#123456"
"##,
        )
        .expect("write theme");

        app.open_change_theme_prompt();
        crate::app::test_support::finish_ui_jobs(&mut app);
        let item_count = match &app.prompt {
            PromptState::ChangeTheme(prompt) => prompt.options.len(),
            other => panic!("expected change theme prompt, got {other:?}"),
        };
        install_change_theme_overlay(&mut app, item_count);

        let target_index = match &app.prompt {
            PromptState::ChangeTheme(prompt) => prompt
                .options
                .iter()
                .position(|option| option.id == "z_mouse_preview")
                .expect("custom theme listed"),
            other => panic!("expected change theme prompt, got {other:?}"),
        };

        let row = 9 + usize_to_u16_wrapping(target_index);
        app.handle_mouse(mouse(MouseEventKind::Down(MouseButton::Left), 15, row));

        match &app.prompt {
            PromptState::ChangeTheme(prompt) => {
                assert_eq!(prompt.selected, target_index);
            }
            other => panic!("expected change theme prompt, got {other:?}"),
        }
        assert_eq!(app.pressed_button, None);
        assert_eq!(app.theme.app_bg, Color::Rgb(0x12, 0x34, 0x56));
    }

    #[test]
    fn change_agent_provider_swaps_in_place_when_stopped() {
        let mut app = test_app(default_bindings());
        let original_session_id = app.engine.sessions[0].id.clone();
        let original_worktree = app.engine.sessions[0]
            .managed_worktree()
            .expect("managed test session")
            .to_string();
        app.engine.sessions[0].provider = ProviderKind::from_str("codex");
        app.engine.sessions[0].status = SessionStatus::Detached;
        app.engine
            .session_store
            .upsert_session(&app.engine.sessions[0])
            .expect("persist session");

        app.rebuild_left_items();
        app.selected_left = app
            .left_items()
            .iter()
            .position(|item| matches!(item, LeftItem::Session(index) if *index == 0))
            .expect("select the seeded session");

        app.open_change_agent_provider_prompt();
        match &mut app.prompt {
            PromptState::ChangeAgentProvider(prompt) => {
                prompt.selected = prompt
                    .options
                    .iter()
                    .position(|option| option.provider.as_str() == "opencode")
                    .expect("opencode option");
            }
            other => panic!("expected change-agent-provider prompt, got {other:?}"),
        }

        app.apply_change_agent_provider();

        assert_eq!(app.engine.sessions.len(), 1);
        assert_eq!(app.engine.sessions[0].id, original_session_id);
        assert_eq!(app.engine.sessions[0].provider.as_str(), "opencode");
        assert_eq!(
            app.engine.sessions[0]
                .managed_worktree()
                .expect("managed test session"),
            original_worktree
        );
        assert!(matches!(app.prompt, PromptState::None));

        let persisted = app
            .engine
            .session_store
            .load_sessions()
            .expect("load sessions");
        assert_eq!(persisted.len(), 1);
        assert_eq!(persisted[0].provider.as_str(), "opencode");

        assert!(app.status.text().contains("will use opencode next launch"));
    }

    /// The warning says the user must exit the running agent and relaunch it.
    /// That stays owed until they do it, so it waits for them rather than for
    /// the warning window.
    #[test]
    fn change_agent_provider_warns_and_holds_the_line_when_agent_is_running() {
        let mut app = test_app(default_bindings());
        app.engine.sessions[0].provider = ProviderKind::from_str("codex");
        app.engine.sessions[0].status = SessionStatus::Active;
        let slot_tab = app.engine.sessions[0].slot_tab_id().to_string();
        // The swap writes the slot tab's row and the session's mirrored
        // provider through one UPDATE, so the fixture's agent has to exist in
        // storage the way a real one always does.
        let seeded = app.engine.sessions[0].clone();
        app.engine
            .session_store
            .create_session(&seeded)
            .expect("persist the fixture agent");

        let worktree = std::path::Path::new(
            app.engine.sessions[0]
                .managed_worktree()
                .expect("managed test session"),
        );
        let provider = PtyClient::spawn(
            "/bin/sh",
            &["-c".to_string(), "sleep 5".to_string()],
            worktree,
            24,
            80,
            1_000,
        )
        .expect("spawn test agent");
        app.engine
            .providers
            .insert(TabId::new(slot_tab.clone()), provider);

        app.rebuild_left_items();
        app.selected_left = app
            .left_items()
            .iter()
            .position(|item| matches!(item, LeftItem::Session(index) if *index == 0))
            .expect("select the running session");

        app.open_change_agent_provider_prompt();
        match &mut app.prompt {
            PromptState::ChangeAgentProvider(prompt) => {
                prompt.selected = prompt
                    .options
                    .iter()
                    .position(|option| option.provider.as_str() == "opencode")
                    .expect("opencode option");
            }
            other => panic!("expected change-agent-provider prompt, got {other:?}"),
        }

        app.apply_change_agent_provider();

        // Provider is swapped now; the warning just tells the user the running
        // PTY hasn't caught up yet.
        assert_eq!(app.engine.sessions[0].provider.as_str(), "opencode");
        let persisted = app
            .engine
            .session_store
            .load_sessions()
            .expect("load sessions");
        assert_eq!(persisted[0].provider.as_str(), "opencode");
        assert!(
            app.engine.providers.contains_key(TabIdRef::new(&slot_tab)),
            "the old PTY keeps running until the user exits it"
        );
        assert_eq!(
            app.status.tone(),
            crate::statusline::StatusTone::Warning,
            "status should be a warning, not an error"
        );
        let message = app.status.message().clone();
        assert!(
            message.contains("still running") && message.contains("opencode"),
            "status should explain the agent still runs the old provider, got: {message}"
        );
        assert!(matches!(app.prompt, PromptState::None));

        let window = std::time::Duration::from_secs(6);
        app.status.set_clear_after(window);
        let _ = app.status.tick(
            std::time::Instant::now() + window * 4,
            dux_core::statusline::BUSY_TIMEOUT,
        );
        assert!(
            app.status.message().contains("still running"),
            "the relaunch is still owed, so the warning waits for the user: {}",
            app.status.message()
        );

        // Clean up so the PTY doesn't outlive the test.
        app.engine.providers.remove(TabIdRef::new(&slot_tab));
    }

    #[test]
    fn change_agent_provider_preserves_resume_for_previously_started_provider() {
        let mut app = test_app(default_bindings());
        app.engine.sessions[0].provider = ProviderKind::from_str("claude");
        app.engine.sessions[0].status = SessionStatus::Detached;
        app.engine.sessions[0].started_providers = vec!["codex".to_string(), "claude".to_string()];
        app.engine
            .session_store
            .upsert_session(&app.engine.sessions[0])
            .expect("persist session with history");

        app.rebuild_left_items();
        app.selected_left = app
            .left_items()
            .iter()
            .position(|item| matches!(item, LeftItem::Session(index) if *index == 0))
            .expect("select the seeded session");

        app.open_change_agent_provider_prompt();
        match &mut app.prompt {
            PromptState::ChangeAgentProvider(prompt) => {
                let codex_option = prompt
                    .options
                    .iter()
                    .find(|option| option.provider.as_str() == "codex")
                    .expect("codex option present");
                assert!(
                    codex_option.resume_available,
                    "codex was started earlier, so the picker should advertise resume"
                );
                prompt.selected = prompt
                    .options
                    .iter()
                    .position(|option| option.provider.as_str() == "codex")
                    .expect("codex option");
            }
            other => panic!("expected change-agent-provider prompt, got {other:?}"),
        }

        app.apply_change_agent_provider();

        assert_eq!(app.engine.sessions[0].provider.as_str(), "codex");
        let session = app.engine.sessions[0].clone();
        assert!(
            app.engine.should_resume_session(&session),
            "codex was launched on this worktree earlier, so resume must be active"
        );
        assert!(
            app.status.text().contains("resume its prior session"),
            "status should note resume is happening, got: {}",
            app.status.text()
        );
    }

    #[test]
    fn change_agent_provider_marks_providers_without_resume_support() {
        let mut app = test_app(default_bindings());
        app.engine.sessions[0].provider = ProviderKind::from_str("codex");
        app.engine.sessions[0].status = SessionStatus::Detached;
        // Pretend copilot was launched earlier, but it still shouldn't advertise
        // resume because copilot's config has `resume_args: None`.
        app.engine.sessions[0].started_providers = vec!["copilot".to_string()];

        app.rebuild_left_items();
        app.selected_left = app
            .left_items()
            .iter()
            .position(|item| matches!(item, LeftItem::Session(index) if *index == 0))
            .expect("select the seeded session");

        app.open_change_agent_provider_prompt();
        match &app.prompt {
            PromptState::ChangeAgentProvider(prompt) => {
                let copilot = prompt
                    .options
                    .iter()
                    .find(|option| option.provider.as_str() == "copilot")
                    .expect("copilot option present");
                assert!(
                    !copilot.supports_resume,
                    "copilot is configured without resume_args, so supports_resume must be false"
                );
                assert!(
                    !copilot.resume_available,
                    "even with prior launches, copilot cannot resume"
                );

                let codex = prompt
                    .options
                    .iter()
                    .find(|option| option.provider.as_str() == "codex")
                    .expect("codex option present");
                assert!(
                    codex.supports_resume,
                    "codex supports resume via resume_args"
                );
            }
            other => panic!("expected change-agent-provider prompt, got {other:?}"),
        }
    }

    #[test]
    fn change_agent_provider_picker_opens_on_the_agents_current_provider() {
        let mut app = test_app(default_bindings());
        // The session runs codex, which is not the first provider the config
        // lists, so opening on the first entry would offer a change the user
        // never asked for.
        app.open_change_agent_provider_prompt();

        let PromptState::ChangeAgentProvider(prompt) = &app.prompt else {
            panic!("expected the change-agent-provider picker");
        };
        let chosen = &prompt.options[prompt.selected];
        assert!(chosen.is_current, "the picker opens on a current provider");
        assert_eq!(chosen.provider.as_str(), "codex");
    }

    #[test]
    fn new_tab_picker_confirm_creates_tab_with_chosen_provider() {
        let mut app = test_app(default_bindings());
        let session_id = app.engine.sessions[0].id.clone();

        app.open_new_tab_provider_prompt()
            .expect("open new-agent-tab picker");
        match &mut app.prompt {
            PromptState::ChangeAgentProvider(prompt) => {
                prompt.selected = prompt
                    .options
                    .iter()
                    .position(|option| option.provider.as_str() == "opencode")
                    .expect("opencode option");
            }
            other => panic!("expected new-agent-tab picker prompt, got {other:?}"),
        }

        app.apply_change_agent_provider();

        assert!(matches!(app.prompt, PromptState::None));
        assert_eq!(
            app.engine
                .session_store
                .count_agent_tabs(&session_id)
                .expect("count tabs"),
            1
        );
        let created = app
            .engine
            .agent_tabs
            .values()
            .find(|tab| tab.session_id == session_id)
            .expect("tab row exists");
        assert_eq!(created.provider.as_str(), "opencode");
        assert_eq!(
            app.focused_tabs
                .get(&session_id)
                .map(std::string::String::as_str),
            Some(created.id.as_str()),
            "the new tab should be focused"
        );
    }

    #[test]
    fn new_tab_picker_single_provider_skips_modal_and_creates() {
        let mut app = test_app(default_bindings());
        let session_id = app.engine.sessions[0].id.clone();
        app.engine
            .config
            .providers
            .commands
            .retain(|name, _| name == "codex");
        assert_eq!(app.engine.config.providers.commands.len(), 1);

        app.open_new_tab_provider_prompt()
            .expect("open handler with a single configured provider");

        assert!(
            matches!(app.prompt, PromptState::None),
            "a single configured provider should skip the modal"
        );
        let created = app
            .engine
            .agent_tabs
            .values()
            .find(|tab| tab.session_id == session_id)
            .expect("tab row exists");
        assert_eq!(created.provider.as_str(), "codex");
    }

    /// A standalone terminal is an ordinary sidebar element: it sorts with the
    /// others under every sort mode, including the manual drag order, rather
    /// than being pinned somewhere or dropped.
    #[test]
    fn a_standalone_terminal_sorts_with_the_others_under_every_sort_mode() {
        let mut app = test_app(default_bindings());
        app.engine.config.terminal.command = "cat".to_string();
        app.engine.config.terminal.args = vec![];

        let (project_tid, _) = app
            .engine
            .create_project_terminal("project-1", 24, 80)
            .expect("project terminal");
        let (standalone_tid, _) = app
            .engine
            .create_standalone_terminal(24, 80)
            .expect("standalone terminal");
        // Distinctive names so the two name-sort modes have something to order
        // by, and the standalone one sorts LAST by name so the ascending and
        // descending cases are genuinely different.
        app.engine
            .companion_terminals
            .get_mut(&standalone_tid)
            .unwrap()
            .label = "zsh".to_string();
        app.engine
            .companion_terminals
            .get_mut(&project_tid)
            .unwrap()
            .label = "ash".to_string();

        for mode in [
            "manual",
            "created",
            "updated",
            "name",
            "name_desc",
            "active",
        ] {
            app.engine.config.ui.agent_sort = mode.to_string();
            app.rebuild_left_items();
            let ids = terminal_row_ids(&app);
            assert!(
                ids.contains(&standalone_tid) && ids.contains(&project_tid),
                "both terminals must be listed under sort mode {mode}; got {ids:?}"
            );
        }

        // Manual is the drag order, so it is the spawn order verbatim.
        app.engine.config.ui.agent_sort = "manual".to_string();
        app.rebuild_left_items();
        assert_eq!(
            terminal_row_ids(&app),
            vec![project_tid.clone(), standalone_tid.clone()]
        );
        // Name ascending puts "ash" before "zsh"; descending flips it, which is
        // only meaningful because the standalone row takes part in the compare.
        app.engine.config.ui.agent_sort = "name_desc".to_string();
        app.rebuild_left_items();
        assert_eq!(terminal_row_ids(&app), vec![standalone_tid, project_tid]);
    }

    #[test]
    fn toggle_git_pane_collapses_right() {
        let mut app = test_app(default_bindings());
        assert!(!app.panes.right_collapsed);

        app.handle_key(KeyEvent::new(KeyCode::Char(']'), KeyModifiers::NONE))
            .unwrap();
        assert!(app.panes.right_collapsed);

        app.handle_key(KeyEvent::new(KeyCode::Char(']'), KeyModifiers::NONE))
            .unwrap();
        assert!(!app.panes.right_collapsed);
    }

    #[test]
    fn collapse_git_pane_moves_focus_from_files() {
        let mut app = test_app(default_bindings());
        app.focus = FocusPane::Files;

        app.handle_key(KeyEvent::new(KeyCode::Char(']'), KeyModifiers::NONE))
            .unwrap();

        assert!(app.panes.right_collapsed);
        assert_eq!(app.focus, FocusPane::Center);
    }

    #[test]
    fn remove_git_pane_hides_right() {
        let mut app = test_app(default_bindings());
        assert!(!app.panes.right_hidden);
        assert!(app.engine.config.ui.show_changes_pane);

        app.execute_command("toggle-remove-git-pane").unwrap();
        assert!(app.panes.right_hidden);
        // The toggle keeps the persisted setting in sync with the pane state.
        assert!(!app.engine.config.ui.show_changes_pane);

        app.execute_command("toggle-remove-git-pane").unwrap();
        assert!(!app.panes.right_hidden);
        assert!(app.engine.config.ui.show_changes_pane);
    }

    #[test]
    fn remove_git_pane_moves_focus_from_files() {
        let mut app = test_app(default_bindings());
        app.focus = FocusPane::Files;

        app.execute_command("toggle-remove-git-pane").unwrap();

        assert!(app.panes.right_hidden);
        assert_eq!(app.focus, FocusPane::Center);
    }

    #[test]
    fn focus_skips_removed_git_pane_backward() {
        let mut app = test_app(default_bindings());
        app.panes.right_hidden = true;
        app.focus = FocusPane::Left;

        // Shift-Tab from Left should skip Files and go to Center
        app.handle_key(KeyEvent::new(KeyCode::BackTab, KeyModifiers::SHIFT))
            .unwrap();

        assert_eq!(app.focus, FocusPane::Center);
    }

    /// The toggle's "on" message must name keys that still reach dux from the
    /// typeable pane. Resolving the pane actions through `label_for` names
    /// their FIRST key, which is Tab: the message would hand the user the very
    /// key it had just given to the agent.
    #[test]
    fn toggling_tab_reaches_agent_on_names_the_pane_chords_never_tab() {
        let mut app = test_app(default_bindings());
        app.engine.config.ui.tab_reaches_agent = false;

        app.toggle_tab_reaches_agent();

        let message = app.status.message();
        assert!(
            message.contains("Use Ctrl-o and Ctrl-y to move between panes."),
            "the message must name the surviving pane chords, got: {message}"
        );
        assert!(
            !message.contains("Use Tab"),
            "the message must never offer Tab as the way out, got: {message}"
        );
        assert_eq!(
            app.status.tone(),
            crate::statusline::StatusTone::Info,
            "a usable way out is not a warning"
        );
    }

    /// A user who binds both pane actions to Tab alone and turns the option on
    /// has no keyboard way off the pane. dux does not overrule their bindings,
    /// so this is a warning rather than a refusal, and it names the key to
    /// rebind.
    #[test]
    fn toggling_tab_reaches_agent_on_with_no_pane_chord_warns_and_says_what_to_rebind() {
        let mut app = test_app(bindings_with_overrides(&[
            (Action::FocusNext, &["tab"]),
            (Action::FocusPrev, &["shift-tab"]),
        ]));
        app.engine.config.ui.tab_reaches_agent = false;

        app.toggle_tab_reaches_agent();

        let message = app.status.message();
        assert_eq!(
            app.status.tone(),
            crate::statusline::StatusTone::Warning,
            "a pane with no way out is a warning, got: {message}"
        );
        assert!(
            message.contains("no pane chord reaches dux"),
            "the warning must say the pane has no way out, got: {message}"
        );
        assert!(
            message.contains("focus_next") && message.contains("[keys]"),
            "the warning must name what to rebind and where, got: {message}"
        );
    }

    #[test]
    fn change_default_provider_updates_config_and_refreshes_projects() {
        let mut app = test_app(default_bindings());
        app.engine.config.defaults.provider = "codex".to_string();

        // project-2 pins itself to "opencode" and must not be touched.
        let pinned = Project {
            id: "project-2".to_string(),
            name: "pinned".to_string(),
            path: app.engine.paths.root.join("pinned").display().to_string(),
            explicit_default_provider: Some(ProviderKind::from_str("opencode")),
            default_provider: ProviderKind::from_str("opencode"),
            leading_branch: Some("main".to_string()),
            auto_reopen_agents: None,
            startup_command: None,
            env: BTreeMap::default(),
            current_branch: "main".to_string(),
            branch_status: ProjectBranchStatus::Unknown,
            path_missing: false,
            created_at: None,
        };
        app.engine
            .session_store
            .upsert_project(&ProjectConfig {
                id: pinned.id.clone(),
                path: pinned.path.clone(),
                name: Some(pinned.name.clone()),
                default_provider: Some("opencode".to_string()),
                leading_branch: Some("main".to_string()),
                auto_reopen_agents: None,
                startup_command: None,
                env: pinned.env.clone(),
            })
            .expect("seed pinned project");
        app.engine.projects.push(pinned);

        let original_session_provider = app.engine.sessions[0].provider.clone();

        app.open_change_default_provider_prompt();
        match &mut app.prompt {
            PromptState::ChangeDefaultProvider(prompt) => {
                prompt.selected = prompt
                    .options
                    .iter()
                    .position(|option| option.provider.as_str() == "claude")
                    .expect("claude option present");
            }
            other => panic!("expected change-default-provider prompt, got {other:?}"),
        }

        app.apply_change_default_provider();

        // Config was updated in memory and on disk.
        assert_eq!(app.engine.config.defaults.provider, "claude");
        let persisted = crate::config::ensure_config(&app.engine.paths).expect("reload config");
        assert_eq!(persisted.defaults.provider, "claude");

        // Inherited project picks up the new default.
        let inherited = app
            .engine
            .projects
            .iter()
            .find(|project| project.id == "project-1")
            .expect("inherited project present");
        assert_eq!(inherited.default_provider.as_str(), "claude");

        // Pinned project keeps its explicit override.
        let pinned = app
            .engine
            .projects
            .iter()
            .find(|project| project.id == "project-2")
            .expect("pinned project present");
        assert_eq!(pinned.default_provider.as_str(), "opencode");

        // Existing sessions are untouched: the provider is frozen at creation.
        assert_eq!(app.engine.sessions[0].provider, original_session_provider);

        assert!(matches!(app.prompt, PromptState::None));
        assert!(
            app.status
                .text()
                .contains("Global default provider changed to claude")
        );
    }

    /// A provider removed (from a browser, say) while the picker is open is
    /// refused on confirm rather than written as the default.
    #[test]
    fn change_default_provider_refuses_a_provider_removed_while_the_picker_was_open() {
        let mut app = test_app(default_bindings());
        app.engine.config.providers.commands.insert(
            "mytool".to_string(),
            dux_core::config::ProviderCommandConfig {
                command: "sh".to_string(),
                ..Default::default()
            },
        );
        app.open_change_default_provider_prompt();
        match &mut app.prompt {
            PromptState::ChangeDefaultProvider(prompt) => {
                prompt.selected = prompt
                    .options
                    .iter()
                    .position(|option| option.provider.as_str() == "mytool")
                    .expect("mytool option present");
            }
            other => panic!("expected change-default-provider prompt, got {other:?}"),
        }
        app.engine.config.providers.commands.shift_remove("mytool");

        app.apply_change_default_provider();

        assert_eq!(app.engine.config.defaults.provider, "claude");
        assert!(app.status.text().contains("is not configured"));
    }

    #[test]
    fn change_project_default_provider_updates_selected_project_only() {
        let mut app = test_app(default_bindings());
        app.engine.config.defaults.provider = "codex".to_string();

        let pinned = Project {
            id: "project-2".to_string(),
            name: "pinned".to_string(),
            path: app.engine.paths.root.join("pinned").display().to_string(),
            explicit_default_provider: Some(ProviderKind::from_str("opencode")),
            default_provider: ProviderKind::from_str("opencode"),
            leading_branch: Some("main".to_string()),
            auto_reopen_agents: None,
            startup_command: None,
            env: BTreeMap::default(),
            current_branch: "main".to_string(),
            branch_status: ProjectBranchStatus::Unknown,
            path_missing: false,
            created_at: None,
        };
        app.engine
            .session_store
            .upsert_project(&ProjectConfig {
                id: pinned.id.clone(),
                path: pinned.path.clone(),
                name: Some(pinned.name.clone()),
                default_provider: Some("opencode".to_string()),
                leading_branch: Some("main".to_string()),
                auto_reopen_agents: None,
                startup_command: None,
                env: pinned.env.clone(),
            })
            .expect("seed pinned project");
        app.engine.projects.push(pinned);

        app.open_change_project_default_provider_prompt()
            .expect("open project provider picker");
        match &mut app.prompt {
            PromptState::ChangeProjectDefaultProvider(prompt) => {
                prompt.selected = prompt
                    .options
                    .iter()
                    .position(|option| {
                        option
                            .provider
                            .as_ref()
                            .is_some_and(|provider| provider.as_str() == "claude")
                    })
                    .expect("claude option present");
            }
            other => panic!("expected change-project-default-provider prompt, got {other:?}"),
        }

        app.apply_change_project_default_provider();
        drain_until(&mut app, "project default provider changed status", |app| {
            app.status.text().contains("changed to claude")
        });

        assert_eq!(app.engine.config.defaults.provider, "codex");
        let persisted = app
            .engine
            .session_store
            .load_projects()
            .expect("load projects");
        let inherited_cfg = persisted
            .iter()
            .find(|project| project.id == "project-1")
            .expect("project-1 config");
        assert_eq!(inherited_cfg.default_provider.as_deref(), Some("claude"));

        let pinned_cfg = persisted
            .iter()
            .find(|project| project.id == "project-2")
            .expect("project-2 config");
        assert_eq!(pinned_cfg.default_provider.as_deref(), Some("opencode"));

        let project = app
            .engine
            .projects
            .iter()
            .find(|project| project.id == "project-1")
            .expect("updated project");
        assert_eq!(project.default_provider.as_str(), "claude");

        assert!(
            app.status
                .text()
                .contains("Project provider for \"demo\" changed to claude")
        );
    }

    #[test]
    fn change_project_default_provider_to_a_provider_removed_meanwhile_is_refused_cleanly() {
        let mut app = test_app(default_bindings());
        with_mytool(&mut app);
        app.open_change_project_default_provider_prompt()
            .expect("open project provider picker");
        match &mut app.prompt {
            PromptState::ChangeProjectDefaultProvider(prompt) => {
                prompt.selected = prompt
                    .options
                    .iter()
                    .position(|option| {
                        option
                            .provider
                            .as_ref()
                            .is_some_and(|provider| provider.as_str() == "mytool")
                    })
                    .expect("mytool option present");
            }
            other => panic!("expected change-project-default-provider prompt, got {other:?}"),
        }
        remove_mytool_through_a_save(&mut app);
        let live_before = app.engine.live_status_keys.len();

        app.apply_change_project_default_provider();

        assert!(
            app.status
                .text()
                .contains("Provider \"mytool\" is not configured"),
            "{}",
            app.status.text()
        );
        assert!(app.pending_persist_ops.is_empty(), "no save is waiting");
        assert_eq!(
            app.engine.live_status_keys.len(),
            live_before,
            "no status operation was left running"
        );
        assert_ne!(app.engine.projects[0].default_provider.as_str(), "mytool");
    }

    #[test]
    fn change_agent_provider_to_a_provider_removed_meanwhile_is_refused_cleanly() {
        let mut app = test_app(default_bindings());
        with_mytool(&mut app);
        app.engine.sessions[0].status = SessionStatus::Detached;
        app.rebuild_left_items();
        app.selected_left = app
            .left_items()
            .iter()
            .position(|item| matches!(item, LeftItem::Session(index) if *index == 0))
            .expect("select the seeded session");
        app.open_change_agent_provider_prompt();
        match &mut app.prompt {
            PromptState::ChangeAgentProvider(prompt) => {
                prompt.selected = prompt
                    .options
                    .iter()
                    .position(|option| option.provider.as_str() == "mytool")
                    .expect("mytool option");
            }
            other => panic!("expected change-agent-provider prompt, got {other:?}"),
        }
        remove_mytool_through_a_save(&mut app);

        app.apply_change_agent_provider();

        assert!(
            app.status
                .text()
                .contains("Provider \"mytool\" is not configured"),
            "{}",
            app.status.text()
        );
        assert_ne!(app.engine.sessions[0].provider.as_str(), "mytool");
    }

    #[test]
    fn change_project_default_provider_can_revert_to_global_default() {
        let mut app = test_app(default_bindings());
        app.engine.config.defaults.provider = "codex".to_string();
        app.engine
            .session_store
            .update_project_default_provider(&app.engine.projects[0].id, Some("gemini"))
            .expect("seed project override");
        app.engine.projects[0].explicit_default_provider = Some(ProviderKind::from_str("gemini"));
        app.engine.projects[0].default_provider = ProviderKind::from_str("gemini");

        app.open_change_project_default_provider_prompt()
            .expect("open project provider picker");
        match &mut app.prompt {
            PromptState::ChangeProjectDefaultProvider(prompt) => {
                prompt.selected = prompt
                    .options
                    .iter()
                    .position(|option| option.provider.is_none())
                    .expect("inherit option present");
            }
            other => panic!("expected change-project-default-provider prompt, got {other:?}"),
        }

        app.apply_change_project_default_provider();
        drain_until(
            &mut app,
            "project default provider inherited status",
            |app| {
                app.status
                    .text()
                    .contains("now inherits the global default provider")
            },
        );

        let persisted = app
            .engine
            .session_store
            .load_projects()
            .expect("load projects");
        let config = persisted
            .iter()
            .find(|project| project.id == "project-1")
            .expect("project-1 config");
        assert_eq!(config.default_provider, None);
        assert_eq!(app.engine.projects[0].default_provider.as_str(), "codex");
        assert!(
            app.status
                .text()
                .contains("\"demo\" now inherits the global default provider (codex)")
        );
    }

    #[test]
    fn header_shows_project_and_global_provider_when_project_is_overridden() {
        use ratatui::Terminal;
        use ratatui::backend::TestBackend;

        let mut app = test_app(default_bindings());
        app.engine.config.defaults.provider = "claude".to_string();
        app.engine.projects[0].explicit_default_provider = Some(ProviderKind::from_str("codex"));
        app.engine.projects[0].default_provider = ProviderKind::from_str("codex");
        app.engine.sessions[0].provider = ProviderKind::from_str("gemini");
        app.rebuild_left_items();
        app.selected_left = app
            .left_items()
            .iter()
            .position(|item| matches!(item, LeftItem::Session(index) if *index == 0))
            .expect("select the seeded session");

        let backend = TestBackend::new(200, 24);
        let mut terminal = Terminal::new(backend).expect("terminal");
        terminal
            .draw(|frame| app.render(frame))
            .expect("render frame");
        let rendered: String = terminal
            .backend()
            .buffer()
            .content
            .iter()
            .map(ratatui::buffer::Cell::symbol)
            .collect();

        assert!(
            rendered.contains("project provider: codex"),
            "expected project provider label, got: {rendered}"
        );
        assert!(
            rendered.contains("global default: claude"),
            "expected global default label, got: {rendered}"
        );
        assert!(
            rendered.contains("current provider: gemini"),
            "expected current provider label, got: {rendered}"
        );
    }

    #[test]
    fn header_uses_default_provider_label_when_project_inherits_global_default() {
        use ratatui::Terminal;
        use ratatui::backend::TestBackend;

        let mut app = test_app(default_bindings());
        app.engine.config.defaults.provider = "codex".to_string();
        app.engine.projects[0].explicit_default_provider = None;
        app.engine.projects[0].default_provider = ProviderKind::from_str("codex");
        app.engine.sessions[0].provider = ProviderKind::from_str("codex");
        app.rebuild_left_items();
        app.selected_left = app
            .left_items()
            .iter()
            .position(|item| matches!(item, LeftItem::Session(index) if *index == 0))
            .expect("select the seeded session");

        let backend = TestBackend::new(200, 24);
        let mut terminal = Terminal::new(backend).expect("terminal");
        terminal
            .draw(|frame| app.render(frame))
            .expect("render frame");
        let rendered: String = terminal
            .backend()
            .buffer()
            .content
            .iter()
            .map(ratatui::buffer::Cell::symbol)
            .collect();

        assert!(
            rendered.contains("default provider: codex"),
            "expected default provider label, got: {rendered}"
        );
        assert!(
            !rendered.contains("project provider:"),
            "project provider label should be hidden when inheriting global default, got: {rendered}"
        );
        assert!(
            !rendered.contains("global default:"),
            "global default label should be hidden when the project inherits it, got: {rendered}"
        );
        assert!(
            !rendered.contains("current provider:"),
            "current provider label should be hidden when identical, got: {rendered}"
        );
    }

    #[test]
    fn agent_pane_title_keeps_running_provider_after_swap_while_running() {
        use ratatui::Terminal;
        use ratatui::backend::TestBackend;

        let mut app = test_app(default_bindings());
        app.engine.projects[0].default_provider = ProviderKind::from_str("codex");
        app.engine.sessions[0].provider = ProviderKind::from_str("codex");
        app.engine.sessions[0].status = SessionStatus::Active;
        let slot_tab = app.engine.sessions[0].slot_tab_id().to_string();

        // Spawn a real PTY so the session looks live.
        let worktree = std::path::Path::new(
            app.engine.sessions[0]
                .managed_worktree()
                .expect("managed test session"),
        );
        let pty = PtyClient::spawn(
            "/bin/sh",
            &["-c".to_string(), "sleep 5".to_string()],
            worktree,
            24,
            80,
            1_000,
        )
        .expect("spawn test agent");
        app.engine
            .providers
            .insert(TabId::new(slot_tab.clone()), pty);

        app.rebuild_left_items();
        app.selected_left = app
            .left_items()
            .iter()
            .position(|item| matches!(item, LeftItem::Session(index) if *index == 0))
            .expect("select the running session");

        // Swap provider while the agent is still running.
        app.open_change_agent_provider_prompt();
        match &mut app.prompt {
            PromptState::ChangeAgentProvider(prompt) => {
                prompt.selected = prompt
                    .options
                    .iter()
                    .position(|option| option.provider.as_str() == "opencode")
                    .expect("opencode option");
            }
            other => panic!("expected picker, got {other:?}"),
        }
        app.apply_change_agent_provider();

        // session.provider is now opencode, but the PTY is still running codex;
        // running_provider_for should reflect that.
        assert_eq!(app.engine.sessions[0].provider.as_str(), "opencode");
        assert_eq!(
            app.engine
                .running_provider_for(&app.engine.sessions[0])
                .as_str(),
            "codex"
        );

        let backend = TestBackend::new(200, 30);
        let mut terminal = Terminal::new(backend).expect("terminal");
        terminal
            .draw(|frame| app.render(frame))
            .expect("render frame");
        let rendered: String = terminal
            .backend()
            .buffer()
            .content
            .iter()
            .map(ratatui::buffer::Cell::symbol)
            .collect();
        assert!(
            rendered.contains("Codex agent"),
            "pane title should still say Codex (running) after the swap, got: {rendered}"
        );
        assert!(
            !rendered.contains("Opencode agent"),
            "pane title should NOT claim Opencode is running yet, got: {rendered}"
        );

        // The flat sidebar row carries no provider suffix (it matches the web
        // row: name + PR on line one, project + state on line two); the running
        // provider surfaces in the center pane title and the agent tab strip.

        // Tearing down the PTY clears the pin: the next launch will be opencode.
        app.engine.providers.remove(TabIdRef::new(&slot_tab));
        app.engine
            .running_provider_pins
            .remove(TabIdRef::new(&slot_tab));
        assert_eq!(
            app.engine
                .running_provider_for(&app.engine.sessions[0])
                .as_str(),
            "opencode"
        );
    }

    #[test]
    fn provider_picker_rows_confirm_on_double_click() {
        // ChangeAgentProvider.
        let mut app = test_app(default_bindings());
        app.prompt = PromptState::ChangeAgentProvider(agent_provider_prompt());
        render_once(&mut app);
        let OverlayMouseLayout::ChangeAgentProvider { list, offset, .. } =
            app.overlay_layout.active
        else {
            panic!("agent provider picker must publish its list rect");
        };
        let (cx, cy) = provider_row_point(list, offset, 1);
        double_click(&mut app, cx, cy);
        assert!(
            matches!(app.prompt, PromptState::None),
            "double-clicking a row must confirm the pick and close the agent-provider picker"
        );

        // ChangeDefaultProvider.
        let mut app = test_app(default_bindings());
        app.prompt = PromptState::ChangeDefaultProvider(default_provider_prompt());
        render_once(&mut app);
        let OverlayMouseLayout::ChangeDefaultProvider { list, offset, .. } =
            app.overlay_layout.active
        else {
            panic!("default provider picker must publish its list rect");
        };
        let (cx, cy) = provider_row_point(list, offset, 1);
        double_click(&mut app, cx, cy);
        assert!(
            matches!(app.prompt, PromptState::None),
            "double-clicking a row must confirm the pick and close the default-provider picker"
        );

        // ChangeProjectDefaultProvider.
        let mut app = test_app(default_bindings());
        let project = app.engine.projects[0].clone();
        app.prompt = PromptState::ChangeProjectDefaultProvider(project_default_provider_prompt(
            project.id.clone(),
            project.name.clone(),
        ));
        render_once(&mut app);
        let OverlayMouseLayout::ChangeProjectDefaultProvider { list, offset, .. } =
            app.overlay_layout.active
        else {
            panic!("project provider picker must publish its list rect");
        };
        let (cx, cy) = provider_row_point(list, offset, 1);
        double_click(&mut app, cx, cy);
        assert!(
            matches!(app.prompt, PromptState::None),
            "double-clicking a row must confirm the pick and close the project-provider picker"
        );
    }

    /// The pickers still confirm from the keyboard.
    #[test]
    fn provider_pickers_still_confirm_from_the_keyboard() {
        let confirm = KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE);

        let mut app = test_app(default_bindings());
        let mut prompt = agent_provider_prompt();
        prompt.selected = 1;
        app.prompt = PromptState::ChangeAgentProvider(prompt);
        app.handle_key(confirm).expect("confirm");
        assert!(matches!(app.prompt, PromptState::None));

        let mut app = test_app(default_bindings());
        let mut prompt = default_provider_prompt();
        prompt.selected = 1;
        app.prompt = PromptState::ChangeDefaultProvider(prompt);
        app.handle_key(confirm).expect("confirm");
        assert!(matches!(app.prompt, PromptState::None));

        let mut app = test_app(default_bindings());
        let project = app.engine.projects[0].clone();
        let mut prompt = project_default_provider_prompt(project.id.clone(), project.name);
        prompt.selected = 1;
        app.prompt = PromptState::ChangeProjectDefaultProvider(prompt);
        app.handle_key(confirm).expect("confirm");
        assert!(matches!(app.prompt, PromptState::None));
    }

    /// The picker's footer names the close key, so the key has to reach the
    /// handler through the binding rather than a hardcoded Esc.
    #[test]
    fn the_close_key_leaves_the_tailscale_picker_and_writes_nothing() {
        use dux_core::config::TailscaleMode;
        let mut app = test_app(default_bindings());
        app.engine.config.server.tailscale = "auto".to_string();
        app.open_set_tailscale_mode_prompt();
        if let PromptState::SetTailscaleMode(prompt) = &mut app.prompt {
            prompt.selected = prompt
                .options
                .iter()
                .position(|o| o.mode == TailscaleMode::No)
                .expect("no is one of the three");
        }

        let close = press(
            app.bindings
                .first_key_reaching(Action::CloseOverlay, |_| true)
                .expect("a close-overlay binding"),
        );
        app.handle_key(close).expect("the close key");

        assert!(matches!(app.prompt, PromptState::None), "the picker closes");
        assert_eq!(
            app.engine.config.server.tailscale_mode(),
            TailscaleMode::Auto,
            "moving the cursor is not choosing"
        );
        let (_, message) = app.status.most_recent_tui().expect("a status");
        assert_eq!(
            message,
            "Left the Tailscale mode as it was; config.toml is untouched."
        );
    }

    #[test]
    fn the_three_provider_pickers_answer_the_same_keys_identically() {
        let project = {
            let app = test_app(default_bindings());
            app.engine.projects[0].clone()
        };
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
        let selection = |app: &App| -> usize {
            match &app.prompt {
                PromptState::ChangeAgentProvider(p) => p.selected,
                PromptState::ChangeDefaultProvider(p) => p.selected,
                PromptState::ChangeProjectDefaultProvider(p) => p.selected,
                other => panic!("expected a provider picker, got {other:?}"),
            }
        };
        for (name, prompt) in cases {
            let mut app = test_app(bindings_with_overrides(&[
                (Action::MoveDown, &["ctrl-n"]),
                (Action::MoveUp, &["ctrl-e"]),
                (Action::CloseOverlay, &["ctrl-q"]),
            ]));
            app.prompt = prompt.clone();
            assert_eq!(selection(&app), 0, "{name}: starts on the first row");
            app.handle_key(KeyEvent::new(KeyCode::Char('n'), KeyModifiers::CONTROL))
                .expect("move down");
            assert_eq!(selection(&app), 1, "{name}: the bound key moves down");
            // Clamped at the end, never wrapped.
            app.handle_key(KeyEvent::new(KeyCode::Char('n'), KeyModifiers::CONTROL))
                .expect("move down at the end");
            assert_eq!(selection(&app), 1, "{name}: the last row is the last row");
            app.handle_key(KeyEvent::new(KeyCode::Char('e'), KeyModifiers::CONTROL))
                .expect("move up");
            assert_eq!(selection(&app), 0, "{name}: the bound key moves up");
            app.handle_key(KeyEvent::new(KeyCode::Char('e'), KeyModifiers::CONTROL))
                .expect("move up at the top");
            assert_eq!(selection(&app), 0, "{name}: the first row is the first row");
            app.handle_key(KeyEvent::new(KeyCode::Char('q'), KeyModifiers::CONTROL))
                .expect("close");
            assert!(
                matches!(app.prompt, PromptState::None),
                "{name}: the bound close key cancels the picker"
            );
        }
    }

    /// The providers as the engine has them, minus `mytool`, saved through the
    /// engine's own command, the way a browser removes it while a picker here
    /// is still open.
    fn remove_mytool_through_a_save(app: &mut App) {
        let providers = app
            .engine
            .providers_view()
            .providers
            .into_iter()
            .filter(|provider| provider.name != "mytool")
            .map(|provider| dux_core::wire::WireProviderEntry {
                name: provider.name,
                renamed_from: None,
                is_new: false,
                // As a browser sends them back: the settings it read.
                settings: serde_json::from_value(
                    serde_json::to_value(&provider.settings).expect("settings as JSON"),
                )
                .expect("settings a save takes"),
            })
            .collect();
        app.engine
            .apply_wire(dux_core::wire::WireCommand::SaveProviders {
                providers,
                default_provider: None,
                version: None,
            })
            .expect("remove mytool");
        assert!(!app.engine.config.providers.commands.contains_key("mytool"));
    }

    fn with_mytool(app: &mut App) {
        let mut mytool = app.engine.config.providers.commands["claude"].clone();
        mytool.command = "true".to_string();
        app.engine
            .config
            .providers
            .commands
            .insert("mytool".to_string(), mytool);
    }

    /// The rect of visible row `index` in a rendered provider list, taken from
    /// the PUBLISHED layout rather than from any string offset.
    fn provider_row_point(list: Rect, offset: usize, index: usize) -> (u16, u16) {
        (
            list.x + 1,
            list.y + u16::try_from(index - offset).expect("row on screen"),
        )
    }

    fn double_click(app: &mut App, column: u16, row: u16) {
        app.handle_mouse(mouse(MouseEventKind::Down(MouseButton::Left), column, row));
        app.handle_mouse(mouse(MouseEventKind::Up(MouseButton::Left), column, row));
        app.handle_mouse(mouse(MouseEventKind::Down(MouseButton::Left), column, row));
        app.handle_mouse(mouse(MouseEventKind::Up(MouseButton::Left), column, row));
    }
    #[test]
    fn new_tab_picker_esc_creates_no_tab() {
        let mut app = test_app(default_bindings());
        let session_id = app.engine.sessions[0].id.clone();

        app.open_new_tab_provider_prompt()
            .expect("open new-agent-tab picker");
        assert!(matches!(app.prompt, PromptState::ChangeAgentProvider(_)));

        let should_quit = app
            .handle_key(KeyEvent::new(KeyCode::Esc, KeyModifiers::NONE))
            .expect("handle esc");
        assert!(!should_quit);

        assert!(matches!(app.prompt, PromptState::None));
        assert_eq!(
            app.engine
                .session_store
                .count_agent_tabs(&session_id)
                .expect("count tabs"),
            0
        );
    }

    #[test]
    fn toggle_always_show_tabs_flips_and_persists() {
        let mut app = test_app(default_bindings());
        assert!(!app.engine.config.ui.always_show_tab_strip);

        app.execute_command("toggle-always-show-tabs").unwrap();
        assert!(app.engine.config.ui.always_show_tab_strip);

        app.execute_command("toggle-always-show-tabs").unwrap();
        assert!(!app.engine.config.ui.always_show_tab_strip);
    }

    #[test]
    fn toggle_tab_to_agent_flips_and_persists() {
        let mut app = test_app(default_bindings());
        assert!(!app.engine.config.ui.tab_reaches_agent);

        app.execute_command("toggle-tab-to-agent").unwrap();
        assert!(app.engine.config.ui.tab_reaches_agent);

        app.execute_command("toggle-tab-to-agent").unwrap();
        assert!(!app.engine.config.ui.tab_reaches_agent);
    }
}
