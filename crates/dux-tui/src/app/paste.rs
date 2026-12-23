//! Paste routing: a host paste goes to whichever surface owns typing, and to
//! the focused child's PTY when the agent or terminal pane is typeable.

use super::{
    App, FocusPane, FullscreenOverlay, InputTarget, MacroEditFocus, NameNewAgentFocus,
    NameStandaloneAgentFocus, PromptState, PullRequestInputFocus, RenameSessionFocus,
};

impl App {
    /// Route a host-terminal paste to whichever surface owns typing, mirroring
    /// `handle_key`'s ladder. Crossterm delivers a paste as a paste, not keys, so
    /// every typing surface must be reachable here; with no owner it is dropped.
    pub(crate) fn handle_paste(&mut self, text: &str) {
        self.in_input_pass((), |app| app.route_paste(text));
    }

    fn route_paste(&mut self, text: &str) {
        if text.is_empty() {
            return;
        }
        // The input debugger counts a paste and never shows it.
        if self.input_debugger_open() {
            self.record_debug_paste(text.len());
            return;
        }
        // An open modal owns the paste (the ladder's first rung).
        if !matches!(self.prompt, PromptState::None) {
            self.handle_prompt_paste(text);
            return;
        }
        // Fullscreen interactive mode reads raw stdin, so crossterm should never
        // deliver a Paste here; handle it defensively as the raw path would.
        if matches!(
            self.input_target,
            InputTarget::Agent | InputTarget::Terminal
        ) {
            self.paste_to_center_pty(text);
            return;
        }
        // The fullscreen startup-log viewer: its search row is the one typing
        // surface; everything else on that screen is scroll-only.
        if matches!(self.fullscreen_overlay, FullscreenOverlay::StartupLog) {
            let mut changed = false;
            if let Some(viewer) = self.startup_log_viewer.as_mut()
                && viewer.searching
            {
                let before = viewer.search.text.clone();
                viewer.search.insert_str(text);
                changed = viewer.search.text != before;
            }
            if changed {
                self.update_startup_log_search_scroll();
            }
            return;
        }
        // The macro bar's query (type-immediately).
        if let Some(bar) = self.macro_bar.as_mut() {
            bar.input.insert_str(text);
            bar.selected = 0;
            return;
        }
        // The agent-list filter (type-immediately while Left has focus).
        if self.agent_filter.is_some() && self.focus == FocusPane::Left {
            if let Some(input) = self.agent_filter.as_mut() {
                input.insert_str(text);
                self.rebuild_left_items_for_filter();
            }
            return;
        }
        // The help overlay consumes every key and takes no text.
        if self.help_scroll.is_some() {
            return;
        }
        // The engaged commit box: a multiline field, the text arrives
        // verbatim (line breaks included).
        if self.input_target == InputTarget::CommitMessage {
            self.commit_input.insert_str(text);
            return;
        }
        // The typeable center pane: the paste belongs to the child PTY,
        // except while scrolled back, where typing is suppressed.
        if self.center_typeable() && !self.scroll_mode_active() {
            self.paste_to_center_pty(text);
            return;
        }
        // The files-pane search row (type-immediately while open).
        if self.focus == FocusPane::Files && self.files_search_active {
            self.files_search.insert_str(text);
            let query = self.files_search.text.clone();
            let found_match = self.update_files_search(query);
            if !found_match && self.has_files_search() {
                self.set_info("No file matches the current search.");
            }
        }
        // Anything else: nothing owns typing, so the paste is dropped.
    }

    /// The modal half of [`App::handle_paste`]: insert into the open prompt's
    /// focused text field with the same follow-up the char-typing path runs.
    /// Exhaustive over `PromptState`, so a new field cannot become unpasteable.
    #[expect(
        clippy::too_many_lines,
        reason = "one short arm per prompt kind, each pasting into that prompt's own field"
    )]
    fn handle_prompt_paste(&mut self, text: &str) {
        // Follow-ups that need `&mut self` after the prompt borrow ends.
        let mut refresh_path_completions = false;
        let mut select_startup_log: Option<usize> = None;
        match &mut self.prompt {
            // Type-immediately: the palette query.
            PromptState::Command { input, selected } => {
                input.insert_str(text);
                *selected = 0;
            }

            // Filters paste only while their search row is open; a closed row means
            // the list owns the keys, and a paste is typing.
            PromptState::PickProject { list, .. } => {
                if list.searching {
                    list.edit_filter(|filter| {
                        filter.insert_str(text);
                        true
                    });
                }
            }
            PromptState::KillRunning(prompt) => {
                if prompt.list.searching {
                    prompt.list.edit_filter(|filter| {
                        filter.insert_str(text);
                        true
                    });
                    Self::clamp_kill_running_prompt(prompt);
                }
            }
            PromptState::BrowseProjects {
                editing_path,
                path_input,
                searching,
                filter,
                selected,
                project_chooser,
                ..
            } => {
                if *editing_path {
                    path_input.insert_str(text);
                    refresh_path_completions = true;
                } else if project_chooser.is_shown() && project_chooser.focused {
                    // The chooser has the keys, so its search row is the one
                    // a paste can land in.
                    if project_chooser.list.searching {
                        project_chooser.list.edit_filter(|filter| {
                            filter.insert_str(text);
                            true
                        });
                    }
                } else if *searching {
                    filter.insert_str(text);
                    *selected = 0;
                }
            }
            PromptState::StartupCommandLogs(prompt) => {
                if prompt.searching {
                    let before = prompt.filter.text.clone();
                    prompt.filter.insert_str(text);
                    if prompt.filter.text != before {
                        select_startup_log = Self::startup_command_log_filtered_indices(prompt)
                            .first()
                            .copied();
                    }
                }
            }

            // A single-line field takes a paste only while IT has focus; with a
            // checkbox or button focused the paste is dropped, as typed characters are.
            PromptState::RenameSession { input, focus, .. } => {
                if matches!(focus, RenameSessionFocus::Input) {
                    input.insert_str(text);
                }
            }
            PromptState::PullRequestInput { input, focus, .. } => {
                if matches!(focus, PullRequestInputFocus::Input) {
                    input.insert_str(text);
                }
            }
            PromptState::AttachPullRequestInput { input, .. } => {
                input.insert_str(text);
            }
            PromptState::NameStandaloneAgent { input, focus, .. } => {
                if matches!(focus, NameStandaloneAgentFocus::Input) {
                    input.insert_str(text);
                }
            }
            PromptState::NameNewAgent { input, focus, .. } => {
                if matches!(focus, NameNewAgentFocus::Input) {
                    input.insert_str(text);
                }
            }
            PromptState::CloneProject { .. } => {
                self.edit_clone_field(|input| input.insert_str(text));
            }

            // Full-text modal fields take a paste only while ENGAGED: an
            // unengaged field owns no keys at all, and that includes a paste.
            PromptState::ConfigureStartupCommand { input, .. }
            | PromptState::ConfigureProjectEnv { input, .. }
            | PromptState::ConfigureGlobalEnv { input, .. } => {
                if self.input_target == InputTarget::StartupCommand {
                    input.insert_str(text);
                }
            }
            PromptState::EditMacros {
                editing: Some(state),
                pending_delete: None,
                ..
            } => {
                if self.input_target == InputTarget::MacroText {
                    state.text_input.insert_str(text);
                } else if matches!(state.focus, MacroEditFocus::Name) {
                    state.name_input.insert_str(text);
                }
            }
            // Report, confirm and picker modals hold no text field, so a paste is
            // dropped as their key handlers drop plain characters.
            PromptState::None
            | PromptState::EditMacros { .. }
            | PromptState::AgentInfo(_)
            | PromptState::AddProjectFailed { .. }
            | PromptState::FirstLoad(_)
            | PromptState::DebugInput { .. }
            | PromptState::ResourceMonitor { .. }
            | PromptState::ConfigReloadFailed { .. }
            | PromptState::ConfirmDeleteAgent { .. }
            | PromptState::ConfirmDeleteTerminal { .. }
            | PromptState::ConfirmCloseTab { .. }
            | PromptState::ConfirmStopTab { .. }
            | PromptState::ConfirmDetachAgent { .. }
            | PromptState::ConfirmRecreateWorkingCopy { .. }
            | PromptState::ConfirmCheckoutDefaultBranch { .. }
            | PromptState::ConfirmDeleteProject { .. }
            | PromptState::ConfirmRemoveProject { .. }
            | PromptState::ConfirmQuit { .. }
            | PromptState::ConfirmDiscardFile { .. }
            | PromptState::ConfirmInitRepo { .. }
            | PromptState::ConfirmCreateInitialCommit { .. }
            | PromptState::ConfirmNonDefaultBranch { .. }
            | PromptState::ConfirmUseExistingBranch { .. }
            | PromptState::ConfirmKillRunning(_)
            | PromptState::StopPrograms(_)
            | PromptState::PickEditor { .. }
            | PromptState::PickProjectWorktree(_)
            | PromptState::ManageWorktrees(_)
            | PromptState::ConfirmDeleteWorktree(_)
            | PromptState::LeftoverFolderActions(_)
            | PromptState::OwnWorktreeActions(_)
            | PromptState::ConfirmDeleteLeftoverFolder(_)
            | PromptState::ChangeTheme(_)
            | PromptState::ChangeAgentProvider(_)
            | PromptState::ChangeDefaultProvider(_)
            | PromptState::ChangeProjectDefaultProvider(_)
            | PromptState::SetTailscaleMode(_)
            | PromptState::PullRequests(_)
            | PromptState::ProjectActions(_)
            | PromptState::ProjectInfo(_)
            | PromptState::ConfirmChangeBaseBranch(_) => {}

            PromptState::ChangeBaseBranch(prompt) => {
                if prompt.list.searching {
                    prompt.list.edit_filter(|filter| {
                        filter.insert_str(text);
                        true
                    });
                }
            }
        }
        if refresh_path_completions {
            self.refresh_path_editor_completions();
        }
        if let Some(index) = select_startup_log {
            self.select_startup_command_log(index);
        }
    }

    /// Deliver a paste to the focused center PTY: bracketed iff the child enabled
    /// DECSET 2004, else raw with newlines as carriage returns, and stamped as typing
    /// so its echo is not read as work.
    fn paste_to_center_pty(&mut self, text: &str) {
        let Some(provider) = self.selected_terminal_surface_client() else {
            return;
        };
        let bytes = if provider.has_bracketed_paste() {
            let mut bytes = Vec::with_capacity(text.len() + 12);
            bytes.extend_from_slice(b"\x1b[200~");
            bytes.extend_from_slice(text.as_bytes());
            bytes.extend_from_slice(b"\x1b[201~");
            bytes
        } else {
            text.replace("\r\n", "\r").replace('\n', "\r").into_bytes()
        };
        // A paste is a write, so it asks the same question a keystroke does, and
        // asks it in the same breath as the write.
        if !self.write_into_focused_pty(&bytes) {
            return;
        }
        self.terminal_selection = None;
        if let Some(id) = self.selected_terminal_surface_id() {
            self.engine.note_pty_input(&id);
        }
    }
}

#[cfg(test)]
mod tests {
    use crate::app::test_support::{
        default_bindings, paste_child_grid, test_app, typeable_app_with_paste_child,
        wait_for_paste_echo,
    };
    use crate::app::{
        FocusPane, InputTarget, PromptState, RenameSessionFocus, RightSection, TextInput,
    };

    /// A paste into the typeable pane of a child that enabled DECSET 2004 is
    /// wrapped in the bracketed-paste markers, content verbatim.
    #[test]
    fn paste_to_pty_is_wrapped_when_the_child_enabled_bracketed_paste() {
        let mut app = typeable_app_with_paste_child("\\033[?2004h");
        let mut ready = false;
        for _ in 0..400 {
            if app
                .selected_terminal_surface_client()
                .is_some_and(dux_core::pty::PtyClient::has_bracketed_paste)
            {
                ready = true;
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(10));
        }
        assert!(ready, "the child never enabled bracketed paste");

        app.handle_paste("hi\nyou");

        // `cat -v` renders ESC as `^[`, so the wrapped paste reads
        // `^[[200~hi` … `you^[[201~`.
        let rendered = wait_for_paste_echo(&app, "[201~");
        assert!(
            rendered.contains("[200~hi"),
            "the open marker must precede the verbatim text; got {rendered:?}"
        );
        let slot_tab = app.engine.sessions[0].slot_tab_id().to_string();
        assert!(
            app.engine.pty_input.contains_key(&slot_tab),
            "a paste is typing: it must stamp the input window"
        );
    }

    /// Without DECSET 2004 the paste is sent raw, with newlines normalized to
    /// carriage returns (a classic terminal paste).
    #[test]
    fn paste_to_pty_without_2004_is_raw_with_cr_normalized_newlines() {
        let mut app = typeable_app_with_paste_child("");

        app.handle_paste("a\nb");

        // Raw-mode `cat -v` renders the CR as `^M`; no bracket markers.
        let rendered = wait_for_paste_echo(&app, "a^Mb");
        assert!(
            !rendered.contains("[200~"),
            "no bracket markers without DECSET 2004; got {rendered:?}"
        );
    }

    /// The engaged commit box takes a paste verbatim, line breaks included.
    #[test]
    fn paste_into_the_commit_box_keeps_line_breaks() {
        let mut app = test_app(default_bindings());
        app.focus = FocusPane::Files;
        app.right_section = RightSection::CommitInput;
        app.input_target = InputTarget::CommitMessage;

        app.handle_paste("subject\n\nbody line");

        assert_eq!(app.commit_input.text, "subject\n\nbody line");
    }

    /// The palette query is type-immediately, so a paste lands in it and
    /// re-aims the selection, with the copied line's trailing newline dropped
    /// rather than turned into a stray space.
    #[test]
    fn paste_into_the_palette_filter_types_and_reaims_the_selection() {
        let mut app = test_app(default_bindings());
        app.prompt = PromptState::Command {
            input: TextInput::new(),
            selected: 3,
        };

        app.handle_paste("reload-config\n");

        let PromptState::Command { input, selected } = &app.prompt else {
            panic!("palette must stay open");
        };
        assert_eq!(input.text, "reload-config");
        assert_eq!(*selected, 0, "a changed query re-aims the selection");
    }

    /// A modal's single-line field takes the paste while IT has focus, and
    /// drops it while focus sits on the checkbox (typing a field that draws
    /// no caret would be invisible).
    #[test]
    fn paste_into_a_modal_field_follows_focus() {
        let mut app = test_app(default_bindings());
        app.prompt = PromptState::RenameSession {
            session_id: "session-1".to_string(),
            input: TextInput::new(),
            rename_branch: false,
            focus: RenameSessionFocus::Input,
            branch_named: true,
            open_pr: None,
            pushed: false,
        };
        app.handle_paste("new name");
        if let PromptState::RenameSession { input, .. } = &app.prompt {
            assert_eq!(input.text, "new name");
        } else {
            panic!("prompt must stay open");
        }

        if let PromptState::RenameSession { focus, .. } = &mut app.prompt {
            *focus = RenameSessionFocus::RenameBranchCheckbox;
        }
        app.handle_paste(" more");
        if let PromptState::RenameSession { input, .. } = &app.prompt {
            assert_eq!(
                input.text, "new name",
                "a paste with focus on the checkbox is dropped"
            );
        }
    }

    /// A modal full-text field takes a paste only while ENGAGED; unengaged it
    /// owns no keys at all, pastes included.
    #[test]
    fn paste_into_a_configure_modal_requires_engagement() {
        let mut app = test_app(default_bindings());
        app.prompt = PromptState::ConfigureStartupCommand {
            return_to: None,
            project_id: "project-1".to_string(),
            project_name: "demo".to_string(),
            input: TextInput::new().with_multiline(4),
            focus: crate::app::ConfigureFieldFocus::Input,
        };

        app.handle_paste("npm install\nnpm run dev");
        if let PromptState::ConfigureStartupCommand { input, .. } = &app.prompt {
            assert!(
                input.text.is_empty(),
                "an unengaged full-text field takes no paste"
            );
        }

        app.input_target = InputTarget::StartupCommand;
        app.handle_paste("npm install\nnpm run dev");
        if let PromptState::ConfigureStartupCommand { input, .. } = &app.prompt {
            assert_eq!(
                input.text, "npm install\nnpm run dev",
                "the engaged field takes the paste verbatim"
            );
        }
    }

    /// With no typing surface focused the paste is dropped: nothing reaches
    /// a PTY and no binding fires.
    #[test]
    fn paste_with_nothing_focused_is_dropped() {
        let mut app = typeable_app_with_paste_child("");
        app.focus = FocusPane::Left;
        assert!(!app.center_typeable());

        app.handle_paste("hello");

        std::thread::sleep(std::time::Duration::from_millis(300));
        let rendered = paste_child_grid(&app);
        assert!(
            !rendered.contains("hello"),
            "a paste with nothing focused must not reach the PTY; got {rendered:?}"
        );
        assert_eq!(app.commit_input.text, "");
    }
}
