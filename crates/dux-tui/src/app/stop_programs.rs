//! The question a worktree kept for the programs in it puts: stop exactly
//! those programs and delete the worktree, or keep it. The engine finds,
//! stops and removes; this dialog only asks and shows the wait.

use ratatui::Frame;
use ratatui::crossterm::event::KeyEvent;
use ratatui::style::Style;

use super::components::button::{ButtonKind, ButtonPressedTarget};
use super::components::name_chip::prose_lines;
use super::confirm_dialog::{Availability, ConfirmButton, ConfirmDialog};
use super::modal::{ModalKeyStep, TextFieldFocus, modal_key_step};
use super::{
    App, ConfirmAnswer, ConfirmFocus, OverlayMouseLayout, PromptState, StopProgramsPrompt,
};
use crate::keybindings::BindingScope;
use crate::theme::FocusState;

const STOP_LABEL: &str = "Stop and delete";
const STOPPING_LABEL: &str = "Stopping\u{2026}";

impl App {
    /// Put the question to the person, unless another dialog is open: then the
    /// status line holds the sentence, and the worktree manager asks again.
    pub(super) fn ask_stop_programs(&mut self, ask: dux_core::folder_programs::StopProgramsAsk) {
        if !matches!(self.prompt, PromptState::None) {
            return;
        }
        self.prompt = PromptState::StopPrograms(Box::new(StopProgramsPrompt {
            ask,
            focus: ConfirmFocus::Cancel,
            stopping: None,
        }));
    }

    /// The final of the stop this dialog started has landed: the dialog's wait
    /// is over, and the status line says how it ended.
    pub(super) fn stop_programs_ended(&mut self, key: &str) {
        if let PromptState::StopPrograms(prompt) = &self.prompt
            && prompt.stopping.as_deref() == Some(key)
        {
            self.prompt = PromptState::None;
        }
    }

    pub(super) fn handle_stop_programs_prompt_key(&mut self, key: KeyEvent) -> Option<bool> {
        let PromptState::StopPrograms(prompt) = &mut self.prompt else {
            return None;
        };
        let answer = prompt.focus.answer();
        let stopping = prompt.stopping.is_some();
        let action = self.bindings.lookup(&key, BindingScope::Dialog);
        match modal_key_step(action, key, TextFieldFocus::Elsewhere) {
            ModalKeyStep::Close => {
                return Some(self.resolve_stop_programs(ConfirmAnswer::Cancel));
            }
            // Nothing to choose while the programs stop.
            ModalKeyStep::MoveFocus(_) if !stopping => prompt.focus = prompt.focus.toggled(),
            ModalKeyStep::Confirm | ModalKeyStep::ActivateFocus if !stopping => {
                return Some(self.resolve_stop_programs(answer));
            }
            ModalKeyStep::MoveFocus(_)
            | ModalKeyStep::Confirm
            | ModalKeyStep::ActivateFocus
            | ModalKeyStep::FallThroughToField => {}
        }
        Some(false)
    }

    /// Keep the worktree, or stop the programs and delete it. While they stop,
    /// Keep only closes the dialog: the stop runs on and its final still lands.
    pub(super) fn resolve_stop_programs(&mut self, answer: ConfirmAnswer) -> bool {
        let PromptState::StopPrograms(prompt) = &mut self.prompt else {
            return false;
        };
        if prompt.stopping.is_some() {
            if answer == ConfirmAnswer::Cancel {
                self.prompt = PromptState::None;
            }
            return false;
        }
        match answer {
            ConfirmAnswer::Cancel => {
                let folder = prompt.ask.target.folder.clone();
                self.prompt = PromptState::None;
                let kept = self.engine.keep_worktree_with_programs(&folder);
                self.apply_reaction(dux_core::engine::EventReaction::Status(kept));
            }
            ConfirmAnswer::Confirm => {
                let target = prompt.ask.target.clone();
                match self.engine.stop_programs_and_delete_worktree(target) {
                    Ok(busy) => {
                        if let PromptState::StopPrograms(prompt) = &mut self.prompt {
                            prompt.stopping.clone_from(&busy.key);
                        }
                        self.apply_reaction(dux_core::engine::EventReaction::Status(busy));
                    }
                    Err(refused) => {
                        self.prompt = PromptState::None;
                        self.set_error(dux_core::status_text::StatusText::from_error(&refused));
                    }
                }
            }
        }
        false
    }

    pub(super) fn render_stop_programs_prompt(&mut self, frame: &mut Frame<'_>) {
        let PromptState::StopPrograms(prompt) = &self.prompt else {
            return;
        };
        let question = dux_core::prose::Prose::from_segments(prompt.ask.question.iter().cloned());
        let mut body = vec![ratatui::text::Line::from("")];
        body.extend(prose_lines(&question, " ", Style::default(), &self.theme));
        let stopping = prompt.stopping.is_some();
        if stopping {
            body.push(ratatui::text::Line::from(""));
            body.push(ratatui::text::Line::styled(
                " Stopping the programs and deleting the worktree\u{2026}",
                Style::default().fg(self.theme.hint_desc_fg),
            ));
        }
        let (cancel_focus, act_focus) = if prompt.focus.is_confirm() {
            (FocusState::Unfocused, FocusState::Focused)
        } else {
            (FocusState::Focused, FocusState::Unfocused)
        };
        let cancel = ConfirmButton::new(
            "Keep",
            ButtonKind::Confirm,
            ButtonPressedTarget::StopProgramsKeep,
            cancel_focus,
        );
        let act = ConfirmButton::new(
            if stopping { STOPPING_LABEL } else { STOP_LABEL },
            ButtonKind::Danger,
            ButtonPressedTarget::StopProgramsStop,
            act_focus,
        )
        .availability(if stopping {
            Availability::Disabled
        } else {
            Availability::Enabled
        });
        let layout = self.render_confirm_dialog(
            frame,
            &ConfirmDialog {
                title: "Programs in the worktree",
                body,
                controls_height: 0,
                cancel,
                act,
                reserve_labels: &[STOP_LABEL, STOPPING_LABEL],
            },
        );
        self.overlay_layout.active = OverlayMouseLayout::StopPrograms {
            keep_button: layout.cancel,
            stop_button: layout.act,
        };
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::app::test_support::{default_bindings, test_app};

    fn ask() -> dux_core::folder_programs::StopProgramsAsk {
        dux_core::folder_programs::StopProgramsAsk {
            target: dux_core::folder_programs::StopProgramsTarget {
                project_id: "p-missing".to_string(),
                folder: "/w/agent".to_string(),
                delete_branch: false,
                programs: vec![dux_core::folder_programs::NamedProgram {
                    pid: 0,
                    start_time: 1,
                    command: "helper".to_string(),
                    under: None,
                }],
            },
            question: vec![dux_core::prose::ProseSegment::Text("Stop it?".to_string())],
        }
    }

    /// The question opens with Keep focused, and keeping closes it with a
    /// status that says the worktree was kept.
    #[test]
    fn keeping_closes_the_question_and_says_the_worktree_was_kept() {
        let mut app = test_app(default_bindings());
        app.ask_stop_programs(ask());
        let PromptState::StopPrograms(prompt) = &app.prompt else {
            panic!("the question is open");
        };
        assert_eq!(prompt.focus, ConfirmFocus::Cancel);
        app.resolve_stop_programs(ConfirmAnswer::Cancel);
        assert!(matches!(app.prompt, PromptState::None));
        assert!(
            app.status
                .text()
                .starts_with("Kept the worktree at /w/agent"),
            "{}",
            app.status.text()
        );
    }

    /// A stop the engine refuses closes the question and says why.
    #[test]
    fn a_refused_stop_closes_the_question_with_the_reason() {
        let mut app = test_app(default_bindings());
        app.ask_stop_programs(ask());
        app.resolve_stop_programs(ConfirmAnswer::Confirm);
        assert!(matches!(app.prompt, PromptState::None));
        assert!(
            app.status.text().contains("is no longer in dux"),
            "{}",
            app.status.text()
        );
    }

    /// While the programs stop, the dialog stays up with the stop disabled,
    /// and the final under the stop's key closes it.
    #[test]
    fn the_dialog_waits_for_the_stops_final() {
        let mut app = test_app(default_bindings());
        app.prompt = PromptState::StopPrograms(Box::new(StopProgramsPrompt {
            ask: ask(),
            focus: ConfirmFocus::Confirm,
            stopping: Some("op-1".to_string()),
        }));
        assert!(!app.resolve_stop_programs(ConfirmAnswer::Confirm));
        assert!(
            matches!(app.prompt, PromptState::StopPrograms(_)),
            "no second stop"
        );
        app.stop_programs_ended("another-op");
        assert!(matches!(app.prompt, PromptState::StopPrograms(_)));
        app.stop_programs_ended("op-1");
        assert!(matches!(app.prompt, PromptState::None));
    }
}
