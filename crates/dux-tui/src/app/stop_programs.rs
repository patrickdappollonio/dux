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
const STOP_ANYWAY_LABEL: &str = "Stop and delete anyway";
const STOPPING_LABEL: &str = "Stopping\u{2026}";

impl App {
    /// Put the question to the person, unless another dialog is open: then the
    /// status line holds the sentence, and the worktree manager asks again.
    /// Returns whether a settle already heard closes the question, so it is
    /// neither opened nor worth showing.
    pub(super) fn ask_stop_programs(
        &mut self,
        ask: dux_core::folder_programs::StopProgramsAsk,
    ) -> bool {
        if !matches!(self.prompt, PromptState::None) {
            return false;
        }
        // The settle that closes it may have been heard first.
        if self
            .heard_stop_programs_settles
            .values()
            .any(|settle| settle.closes(&ask.target))
        {
            return true;
        }
        self.prompt = PromptState::StopPrograms(Box::new(StopProgramsPrompt {
            ask,
            focus: ConfirmFocus::Cancel,
            stopping: None,
            attached: Vec::new(),
        }));
        false
    }

    /// Show an answer the engine refused: one that found its question already
    /// settled is news, in the warning tone as the browser shows it; any other
    /// refusal is an error.
    fn show_refused_answer(&mut self, error: &anyhow::Error) {
        let reasoned = dux_core::answer::reason_of(error);
        let text = dux_core::status_text::StatusText::from_error(error);
        if reasoned.reason == dux_core::answer::Reason::Changed
            && reasoned.subject == Some(dux_core::answer::Subject::Worktree)
        {
            self.set_warning(text);
        } else {
            self.set_error(text);
        }
    }

    /// The question was settled somewhere, its worktree is being removed, or
    /// its project left dux: the dialog asking it closes, unless it is waiting
    /// for the stop it started itself or was asked after that settle.
    pub(super) fn stop_programs_settled(&mut self, settle: &dux_core::folder_programs::Settle) {
        let newest = self
            .heard_stop_programs_settles
            .get(&settle.settled)
            .is_none_or(|known| known.turn < settle.turn);
        if newest {
            self.heard_stop_programs_settles
                .insert(settle.settled.clone(), settle.clone());
        }
        if let PromptState::StopPrograms(prompt) = &self.prompt
            && prompt.stopping.is_none()
            && settle.closes(&prompt.ask.target)
        {
            self.prompt = PromptState::None;
        }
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
        let PromptState::StopPrograms(prompt) = &self.prompt else {
            return false;
        };
        if prompt.stopping.is_some() {
            if answer == ConfirmAnswer::Cancel {
                self.prompt = PromptState::None;
            }
            return false;
        }
        let target = prompt.ask.target.clone();
        let mut asked = std::mem::replace(&mut self.prompt, PromptState::None);
        if answer == ConfirmAnswer::Cancel {
            match self.engine.keep_worktree_with_programs(
                &target.asked,
                &target.project_id,
                &target.folder,
            ) {
                Ok(kept) => {
                    self.apply_reaction(dux_core::engine::EventReaction::Status(kept));
                }
                Err(error) => self.show_refused_answer(&error),
            }
            return false;
        }
        match self.guarded_by(&asked, |app| {
            app.row_stop_programs_and_delete_worktree(target)
        }) {
            Ok(outcome) => {
                let busy = outcome.status.map(dux_core::wire::WireStatus::into_update);
                // With no key there is nothing to wait for: the status says how it went.
                if let Some(key) = busy.as_ref().and_then(|busy| busy.key.clone())
                    && let PromptState::StopPrograms(prompt) = &mut asked
                {
                    prompt.stopping = Some(key);
                    self.prompt = asked;
                }
                if let Some(busy) = busy {
                    self.apply_reaction(dux_core::engine::EventReaction::Status(busy));
                }
            }
            Err(error) => match super::attachment_presence::attached_refusal(error) {
                Ok(refused) => self.reopen_naming_attached(asked, refused),
                Err(error) => self.show_refused_answer(&error),
            },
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
        body.extend(self.attached_section(
            &prompt.attached,
            super::confirm_dialog::confirm_inner_width(frame.area()),
        ));
        let stop_label = super::render::guarded_confirm_label(STOP_LABEL, &prompt.attached);
        let cancel = ConfirmButton::new(
            "Keep",
            ButtonKind::Confirm,
            ButtonPressedTarget::StopProgramsKeep,
            cancel_focus,
        );
        let act = ConfirmButton::new(
            if stopping {
                STOPPING_LABEL
            } else {
                stop_label.as_str()
            },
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
                reserve_labels: &[STOP_LABEL, STOP_ANYWAY_LABEL, STOPPING_LABEL],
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
                asked: dux_core::folder_programs::QuestionId::next(),
                project_id: "p-missing".to_string(),
                folder: "/w/agent".to_string(),
                delete_branch: false,
                maker_unknown: false,
                programs: vec![dux_core::folder_programs::NamedProgram {
                    pid: 0,
                    start_time: 1,
                    command: "helper".to_string(),
                    session: 0,
                    session_start: 1,
                    under: None,
                }],
            },
            question: vec![dux_core::prose::ProseSegment::Text("Stop it?".to_string())],
        }
    }

    /// The question opens with Keep focused; keeping closes it, and the final
    /// tells the truth about a worktree that is already gone.
    #[test]
    fn keeping_closes_the_question_and_says_what_became_of_the_worktree() {
        let mut app = test_app(default_bindings());
        app.ask_stop_programs(ask());
        let PromptState::StopPrograms(prompt) = &app.prompt else {
            panic!("the question is open");
        };
        assert_eq!(prompt.focus, ConfirmFocus::Cancel);
        app.resolve_stop_programs(ConfirmAnswer::Cancel);
        assert!(matches!(app.prompt, PromptState::None));
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(30);
        while !app.status.text().contains("already gone") {
            assert!(
                std::time::Instant::now() < deadline,
                "{}",
                app.status.text()
            );
            if !app.drain_one_worker_event() {
                std::thread::sleep(std::time::Duration::from_millis(5));
            }
        }
        assert!(
            app.status
                .text()
                .starts_with("The worktree at /w/agent is already gone"),
            "{}",
            app.status.text()
        );
    }

    /// `settled`, as it happens now.
    fn settle(settled: dux_core::folder_programs::Settled) -> dux_core::folder_programs::Settle {
        dux_core::folder_programs::SettledLedger::default().record(settled)
    }

    /// A settle from before the question was asked, such as the one the
    /// worktree manager makes when it admits the removal that then asks,
    /// leaves the question open.
    #[test]
    fn a_settle_from_before_the_question_leaves_it_open() {
        let mut app = test_app(default_bindings());
        let earlier = settle(dux_core::folder_programs::Settled::Worktree(
            "/w/agent".to_string(),
        ));
        app.ask_stop_programs(ask());
        app.apply_reaction(dux_core::engine::EventReaction::StopProgramsSettled(
            earlier,
        ));
        assert!(matches!(app.prompt, PromptState::StopPrograms(_)));
    }

    /// The settle of a question can reach this surface before the question
    /// does, because the question's place in the order is drawn on the removal
    /// worker; the question then never opens, and one asked after it does.
    #[test]
    fn a_settle_heard_before_its_question_closes_it_before_it_opens() {
        let mut app = test_app(default_bindings());
        let question = ask();
        app.apply_reaction(dux_core::engine::EventReaction::StopProgramsSettled(
            settle(dux_core::folder_programs::Settled::Worktree(
                "/w/agent".to_string(),
            )),
        ));
        app.ask_stop_programs(question);
        assert!(matches!(app.prompt, PromptState::None));

        app.ask_stop_programs(ask());
        assert!(
            matches!(app.prompt, PromptState::StopPrograms(_)),
            "a question asked after that settle opens"
        );
    }

    /// An answer to a question settled since it was asked, Keep or Stop,
    /// closes the dialog and the status line says why.
    #[test]
    fn an_answer_to_a_settled_question_closes_the_dialog_with_the_sentence() {
        for answer in [ConfirmAnswer::Cancel, ConfirmAnswer::Confirm] {
            let mut app = test_app(default_bindings());
            let question = ask();
            // Another screen keeps it.
            app.engine
                .keep_worktree_with_programs(&question.target.asked, "p-missing", "/w/agent")
                .expect("a standing question can be kept");
            app.ask_stop_programs(question);
            app.resolve_stop_programs(answer);
            assert!(matches!(app.prompt, PromptState::None), "{answer:?}");
            assert!(
                app.status
                    .text()
                    .contains("the question about the worktree at /w/agent was settled"),
                "{answer:?}: {}",
                app.status.text()
            );
            assert_eq!(
                app.status.tone(),
                crate::statusline::StatusTone::Warning,
                "{answer:?}: a settled question is news, not a failure"
            );
        }
    }

    /// A question a heard settle closes is not opened, and the status line
    /// that carried it does not go on showing a sentence nothing answers.
    #[test]
    fn a_question_a_heard_settle_closes_leaves_no_sentence_on_the_status_line() {
        let mut app = test_app(default_bindings());
        let question = ask();
        app.apply_reaction(dux_core::engine::EventReaction::StopProgramsSettled(
            settle(dux_core::folder_programs::Settled::Worktree(
                "/w/agent".to_string(),
            )),
        ));
        let mut update = dux_core::engine::StatusUpdate::info(
            dux_core::status_text::StatusText::plain(
                "The worktree at /w/agent has programs running in it.",
            )
            .with_ask(dux_core::status_text::StatusAsk::StopPrograms(Box::new(
                question,
            ))),
        );
        update.key = Some("remove-worktree-1".to_string());
        app.apply_reaction(dux_core::engine::EventReaction::Status(update));
        assert!(matches!(app.prompt, PromptState::None));
        assert!(
            !app.status.text().contains("programs running"),
            "{}",
            app.status.text()
        );
    }

    /// The question settled on another surface, or its worktree being
    /// removed, closes the dialog here; a dialog waiting for the stop it
    /// started itself stays until that stop's final.
    #[test]
    fn a_question_settled_elsewhere_closes_the_dialog() {
        let mut app = test_app(default_bindings());
        app.ask_stop_programs(ask());
        app.apply_reaction(dux_core::engine::EventReaction::StopProgramsSettled(
            settle(dux_core::folder_programs::Settled::Worktree(
                "/w/other".to_string(),
            )),
        ));
        assert!(
            matches!(app.prompt, PromptState::StopPrograms(_)),
            "another worktree"
        );
        app.apply_reaction(dux_core::engine::EventReaction::StopProgramsSettled(
            settle(dux_core::folder_programs::Settled::Worktree(
                "/w/agent".to_string(),
            )),
        ));
        assert!(matches!(app.prompt, PromptState::None));

        app.ask_stop_programs(ask());
        app.apply_reaction(dux_core::engine::EventReaction::StopProgramsSettled(
            settle(dux_core::folder_programs::Settled::Project(
                "p-other".to_string(),
            )),
        ));
        assert!(
            matches!(app.prompt, PromptState::StopPrograms(_)),
            "another project"
        );
        app.apply_reaction(dux_core::engine::EventReaction::StopProgramsSettled(
            settle(dux_core::folder_programs::Settled::Project(
                "p-missing".to_string(),
            )),
        ));
        assert!(
            matches!(app.prompt, PromptState::None),
            "its project left dux"
        );

        app.prompt = PromptState::StopPrograms(Box::new(StopProgramsPrompt {
            ask: ask(),
            focus: ConfirmFocus::Confirm,
            stopping: Some("op-1".to_string()),
            attached: Vec::new(),
        }));
        app.apply_reaction(dux_core::engine::EventReaction::StopProgramsSettled(
            settle(dux_core::folder_programs::Settled::Worktree(
                "/w/agent".to_string(),
            )),
        ));
        assert!(
            matches!(app.prompt, PromptState::StopPrograms(_)),
            "its own stop settled it"
        );
    }

    /// A worktree of `app`'s project with a project terminal standing in it,
    /// and the question its removal from the worktree manager puts.
    fn worktree_with_a_terminal_in_it(
        app: &mut App,
    ) -> (
        std::path::PathBuf,
        String,
        dux_core::folder_programs::StopProgramsAsk,
    ) {
        let project = app.engine.projects[0].clone();
        let root = std::path::PathBuf::from(&project.path);
        let worktree = app
            .engine
            .paths
            .worktrees_root
            .join(&project.name)
            .join("kept");
        let added = std::process::Command::new("git")
            .arg("-C")
            .arg(&root)
            .args(["worktree", "add", "-b", "kept", "--"])
            .arg(&worktree)
            .output()
            .expect("run git");
        assert!(added.status.success(), "{added:?}");
        let ready = root.join("terminal-ready");
        app.engine.config.stop_programs_wait_seconds = 1;
        app.engine.config.terminal.command = "sh".to_string();
        app.engine.config.terminal.args = vec![
            "-c".to_string(),
            format!(
                "cd '{}' && touch '{}' && exec sleep 60",
                worktree.display(),
                ready.display()
            ),
        ];
        let (terminal_id, _) = app
            .engine
            .create_project_terminal(&project.id, 24, 80)
            .expect("a project terminal");
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(10);
        while !ready.exists() {
            assert!(std::time::Instant::now() < deadline, "the shell never cd'd");
            std::thread::sleep(std::time::Duration::from_millis(20));
        }
        let Some(dux_core::worktree_manager::RemovalAdmission::Admitted(ticket)) =
            app.engine.admit_manager_removal(
                &project.id,
                &worktree,
                dux_core::worktree_manager::RemovalAsked::Duxs(
                    dux_core::worktree_manager::BranchRemoval::Keep,
                ),
            )
        else {
            panic!("the manager admits the removal");
        };
        let Err(dux_core::worktree_manager::RemovalError::Programs(question)) = ticket.run() else {
            panic!("the removal asks about the terminal standing in the worktree");
        };
        let ask = dux_core::folder_programs::asked(&question)
            .expect("a question")
            .clone();
        (worktree, terminal_id, ask)
    }

    /// Whether the process is still running, not a zombie waiting to be reaped.
    fn is_running(pid: u32) -> bool {
        let listed = std::process::Command::new("ps")
            .args(["-o", "stat=", "-p", &pid.to_string()])
            .output()
            .expect("run ps");
        let state = String::from_utf8_lossy(&listed.stdout);
        let state = state.trim();
        !state.is_empty() && !state.starts_with('Z')
    }

    /// A device that dropped while it drove the terminal a named program runs
    /// under is in the way of the stop: the dialog comes back naming it, and
    /// going ahead over it stops the program and finishes the delete.
    #[test]
    fn a_refused_stop_names_who_is_attached_and_going_ahead_finishes_the_delete() {
        let mut app = test_app(default_bindings());
        let (worktree, terminal_id, ask) = worktree_with_a_terminal_in_it(&mut app);
        let pid = ask.target.programs[0].pid;
        app.engine.attachments.register(
            "browser-tab",
            dux_core::attachments::ConnectionFacts {
                surface: dux_core::attachments::Surface::Browser,
                device: Some("Firefox".to_string()),
                address: Some("10.0.0.7".parse().unwrap()),
                verified: false,
                events: true,
                browser: None,
            },
            None,
        );
        crate::app::test_support::lose_a_driver(
            &app,
            "browser-tab",
            dux_core::attachments::Target {
                kind: dux_core::attachments::TargetKind::Terminal,
                id: terminal_id,
                agent: None,
            },
        );
        app.ask_stop_programs(ask);

        app.resolve_stop_programs(ConfirmAnswer::Confirm);
        let PromptState::StopPrograms(prompt) = &mut app.prompt else {
            panic!("the dialog comes back");
        };
        assert_eq!(prompt.attached.len(), 1, "it names who is in the way");
        assert_eq!(prompt.focus, ConfirmFocus::Cancel);
        assert!(prompt.stopping.is_none(), "nothing was started");
        assert!(worktree.exists());
        assert!(
            is_running(pid),
            "the refused stop signalled nothing: the program is still running"
        );

        prompt.focus = ConfirmFocus::Confirm;
        app.resolve_stop_programs(ConfirmAnswer::Confirm);
        let PromptState::StopPrograms(prompt) = &app.prompt else {
            panic!("the dialog waits for the stop");
        };
        assert!(prompt.stopping.is_some(), "going ahead started the stop");
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(60);
        while !matches!(app.prompt, PromptState::None) {
            assert!(
                std::time::Instant::now() < deadline,
                "{}",
                app.status.text()
            );
            if !app.drain_one_worker_event() {
                std::thread::sleep(std::time::Duration::from_millis(5));
            }
        }
        assert!(
            app.status.text().starts_with("Stopped "),
            "{}",
            app.status.text()
        );
        assert!(!worktree.exists(), "the delete finished");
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
            attached: Vec::new(),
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
