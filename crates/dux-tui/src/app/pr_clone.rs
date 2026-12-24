//! The clone form in pull-request mode, for a pull request whose repository no
//! project is a checkout of. The folder is checked when the form opens and again
//! on the press, and an answer that changes the form waits for another press.

use super::components::{FocusStep, next_focus};
use super::modal::{ModalKeyStep, binding_lookup_is_suppressed, modal_key_step};
use super::mouse_targets::cursor_from_single_line_click;
use super::sessions::flip_randomized_name;
use super::text_input::TextInput;
use super::{
    App, CloneDraft, CloneProjectFocus, FullscreenOverlay, InputTarget, OverlayMouseLayout,
    ProjectChooserIntent, PromptState,
};
use crate::git::{agent_name_char_map, is_valid_agent_name};
use crate::keybindings::{Action, BindingScope};
use crate::statusline::StatusTone;
use anyhow::Result;
use crossterm::event::KeyEvent;
use dux_core::clone_project::{
    FolderReviewCopyQuery, PrDestination, UpfrontReviewCopy, check_pr_destination,
};
use dux_core::engine::Command;
use dux_core::engine::EventReaction;
use dux_core::pr_reference::{
    PullRequestCloneFacts, PullRequestCloneTarget, pr_add_existing_offer_prose,
    pr_clone_offer_incomplete_prose, pr_clone_offer_prose,
};
use dux_core::prose::{Prose, ProseSegment};
use dux_core::status_text::{ReviewCopyAsk, ReviewCopyOutlook};
use dux_core::worker::CreateAgentRequest;
use dux_core::worker::ReviewCopyConsent;
use std::sync::mpsc;
use std::thread;
use std::time::{Duration, Instant};

/// What the folder the form would clone into holds.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum PrFolder {
    /// Missing or empty: the clone goes there.
    Free,
    /// A checkout of the repository, as `path`: it becomes the project.
    Checkout { path: String },
}

/// The pull-request half of the clone form.
#[derive(Clone, Debug)]
pub(crate) struct PullRequestClone {
    /// The pull request as `gh` reported it when the form opened.
    pub(crate) offer: PullRequestCloneFacts,
    /// The reference as the user typed it, parked again when they choose an
    /// existing project instead.
    pub(crate) reference: String,
    /// What could not be checked when no project was found.
    pub(crate) incomplete_summary: Option<String>,
    /// Whether any project exists to choose instead.
    pub(crate) has_projects: bool,
    pub(crate) folder: PrFolder,
    /// Whether the agent will need a review copy, for the folder on screen.
    pub(crate) review_copy: ReviewCopyOutlook,
    pub(crate) review_copy_agreed: bool,
    /// For a checkout, what the last folder check said about the name it was
    /// asked about, when that name is not the pull request's head branch.
    pub(crate) checked_review: Option<(String, ReviewCopyOutlook)>,
    /// Counts every change to the name, the box and the folder, so a press
    /// whose folder check is still out can tell it was overtaken.
    pub(crate) edits: u64,
    /// A folder check is out; a press waits for it.
    pub(crate) checking: bool,
    /// Why the latest folder check was asked for: `Submit` while a press
    /// waits on it, and goes ahead when it agrees.
    pub(crate) check_purpose: PrFolderCheck,
    /// The folder check's refusal, shown in the form.
    pub(crate) error: Option<dux_core::status_text::StatusText>,
}

/// What the form asks about a review copy for the name now in its field.
pub(crate) enum PrReviewQuestion {
    /// Nothing to ask.
    None,
    /// A copy will be made; the box agrees to it.
    Needed(Vec<ProseSegment>),
    /// A copy is needed and no name is free; the user must type another name.
    NoFreeName(Vec<ProseSegment>),
}

impl PullRequestClone {
    pub(crate) fn repository(&self) -> String {
        format!("{}/{}", self.offer.host, self.offer.owner_repo)
    }

    /// The head branch with bidi controls stripped, as the name field is compared.
    pub(crate) fn head_branch(&self) -> String {
        dux_core::bidi::strip_bidi_controls(&self.offer.head_branch)
    }

    pub(crate) fn body(&self) -> Prose {
        let repository = self.repository();
        match (&self.folder, &self.incomplete_summary) {
            (PrFolder::Checkout { path }, _) => {
                pr_add_existing_offer_prose(path, &repository, self.offer.number)
            }
            (PrFolder::Free, Some(summary)) => {
                pr_clone_offer_incomplete_prose(&repository, self.offer.number, summary)
            }
            (PrFolder::Free, None) => pr_clone_offer_prose(&repository, self.offer.number),
        }
    }

    /// Whether the agent named `name` will need a review copy in the folder on
    /// screen; a name that is not the pull request's branch uses the last check.
    pub(crate) fn outlook_for(&self, name: &str) -> ReviewCopyOutlook {
        let name = name.trim();
        let head = self.head_branch();
        if name == head {
            return self.review_copy.clone();
        }
        if let Some((checked, outlook)) = &self.checked_review
            && checked == name
        {
            return outlook.clone();
        }
        dux_core::agent_job::typed_copy_review_outlook(&head, name, self.offer.number)
            .unwrap_or(ReviewCopyOutlook::NotNeeded)
    }

    pub(crate) fn question_for(&self, name: &str) -> PrReviewQuestion {
        match self.outlook_for(name) {
            ReviewCopyOutlook::Needed { warning, .. } => PrReviewQuestion::Needed(warning),
            ReviewCopyOutlook::NoFreeName { message, .. } => PrReviewQuestion::NoFreeName(message),
            ReviewCopyOutlook::NotNeeded | ReviewCopyOutlook::Unknown => PrReviewQuestion::None,
        }
    }

    /// The agreement the request carries: the warning's reason and copy branch,
    /// and only while the box is ticked.
    pub(crate) fn agreement_for(&self, name: &str) -> UpfrontReviewCopy {
        match self.outlook_for(name) {
            ReviewCopyOutlook::Needed {
                reason,
                copy_branch,
                ..
            } if self.review_copy_agreed => UpfrontReviewCopy {
                agreed: true,
                reason: Some(reason),
                branch: Some(copy_branch),
                by_flag: false,
            },
            _ => UpfrontReviewCopy::default(),
        }
    }

    /// The name changed: the answer given to the old question is not one to the
    /// new, and a press overtaken by this must not go ahead.
    pub(crate) fn name_edited(&mut self) {
        self.review_copy_agreed = false;
        self.edits += 1;
    }

    /// The folder changed, so everything told about the old one is stale: the form
    /// goes back to what the offer said, unticked, and the next press checks the new one.
    pub(crate) fn destination_edited(&mut self) {
        self.folder = PrFolder::Free;
        self.review_copy = self.offer.review_copy.clone();
        self.checked_review = None;
        self.review_copy_agreed = false;
        self.error = None;
        self.edits += 1;
    }

    /// The Tab ring for the name now in the field: each stop and whether it is
    /// present.
    pub(crate) fn focus_ring(&self, name: &str) -> [(CloneProjectFocus, bool); 4] {
        [
            (CloneProjectFocus::Destination, true),
            (CloneProjectFocus::AgentName, true),
            (
                CloneProjectFocus::ReviewCopyCheckbox,
                matches!(self.question_for(name), PrReviewQuestion::Needed(_)),
            ),
            (CloneProjectFocus::ChooseExisting, self.has_projects),
        ]
    }
}

/// Why a folder check ran, which decides what its answer does.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum PrFolderCheck {
    /// The form just opened: the answer only sets the state on screen.
    Open,
    /// The user pressed the button: an unchanged answer goes ahead.
    Submit,
}

/// What changed in the form, for [`App::note_pr_clone_edit`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum PrEdit {
    Name,
    Folder,
    Box,
}

/// A clone or add this surface started for a pull request, kept so a question
/// only the server can ask can put the user back where they were.
#[derive(Clone, Debug)]
pub(crate) struct PrCloneAwaiting {
    form: PullRequestClone,
    draft: CloneDraft,
    since: Instant,
}

/// How long a started clone waits for such a question. A clone and the agent
/// create after it take minutes at the outside.
const PR_CLONE_AWAITING_BOUND: Duration = Duration::from_hours(1);

/// A folder check's answer, from its worker.
pub(crate) struct PrCloneFolderAnswer {
    /// The folder as it was typed, so an answer for a folder since edited is
    /// dropped.
    pub(crate) destination: String,
    /// The name the check was asked about, which decides the question for a
    /// name spelled like a review copy.
    pub(crate) agent_name: String,
    /// The form's edit count when the check started.
    pub(crate) edits: u64,
    pub(crate) result:
        Result<(PrFolder, Option<ReviewCopyOutlook>), dux_core::status_text::StatusText>,
}

/// Whether two pull requests are the same one, the repository compared
/// case-insensitively as the project match compares it.
pub(crate) fn same_pull_request(a: &PullRequestCloneTarget, b: &PullRequestCloneTarget) -> bool {
    a.number == b.number
        && a.host.eq_ignore_ascii_case(&b.host)
        && a.owner_repo.eq_ignore_ascii_case(&b.owner_repo)
}

impl App {
    /// Open the clone form for a pull request no project has the repository of,
    /// restoring what an earlier, refused attempt for the same one was given.
    pub(crate) fn open_pull_request_clone_form(
        &mut self,
        reference: String,
        incomplete_summary: Option<String>,
        offer: PullRequestCloneFacts,
    ) {
        self.input_target = InputTarget::None;
        self.fullscreen_overlay = FullscreenOverlay::None;
        let target = offer.target();
        let restored = self
            .clone_draft
            .as_ref()
            .filter(|draft| {
                draft.restorable
                    && draft
                        .pull_request
                        .as_ref()
                        .is_some_and(|facts| same_pull_request(&facts.target(), &target))
            })
            .cloned();
        let mut agent_name = TextInput::new().with_char_map(agent_name_char_map);
        let (destination, destination_edited, start_folder) = if let Some(draft) = restored {
            agent_name.set_text(draft.agent_name);
            (
                draft.destination,
                draft.destination_edited,
                draft.start_folder,
            )
        } else {
            // Never a made-up name: the pull request's head branch when it can be
            // an agent name, else nothing until the user types one.
            let head = dux_core::bidi::strip_bidi_controls(&offer.head_branch);
            if is_valid_agent_name(&head) {
                agent_name.set_text(head);
            }
            let start_folder = dux_core::project_browser::resolve_start_dir(&self.engine.config);
            (
                super::sessions::clone_destination_for(
                    &start_folder,
                    &offer.address,
                    &self.engine.clone_github_hosts(),
                ),
                false,
                start_folder,
            )
        };
        let form = PullRequestClone {
            review_copy: offer.review_copy.clone(),
            offer,
            reference,
            incomplete_summary,
            has_projects: !self.engine.projects.is_empty(),
            folder: PrFolder::Free,
            review_copy_agreed: false,
            checked_review: None,
            edits: 0,
            check_purpose: PrFolderCheck::Open,
            checking: false,
            error: None,
        };
        self.prompt = PromptState::CloneProject {
            address: TextInput::with_text(form.offer.address.clone()),
            destination: TextInput::with_text(destination),
            destination_edited,
            start_folder,
            agent_name,
            randomize_name: false,
            randomized_name: None,
            focus: CloneProjectFocus::Destination,
            pull_request: Some(Box::new(form)),
        };
        self.spawn_pr_clone_folder_check(PrFolderCheck::Open);
    }

    /// Ask a worker what the destination field holds. The answer lands in
    /// [`Self::drain_pr_clone_folder_check`].
    pub(crate) fn spawn_pr_clone_folder_check(&mut self, purpose: PrFolderCheck) {
        let PromptState::CloneProject {
            destination,
            agent_name,
            pull_request: Some(form),
            ..
        } = &mut self.prompt
        else {
            return;
        };
        form.checking = true;
        form.check_purpose = purpose;
        form.error = None;
        let raw = destination.text.trim().to_string();
        let name = agent_name.text.trim().to_string();
        let edits = form.edits;
        let offer = form.offer.clone();
        let policy = self.engine.github_host_policy();
        let projects: Vec<String> = self
            .engine
            .projects
            .iter()
            .map(|project| project.path.clone())
            .collect();
        let worktrees_root = self.engine.paths.worktrees_root.clone();
        let (tx, rx) = mpsc::channel();
        // Replacing the receiver drops a check still out for a folder the user
        // has left behind.
        self.pr_clone_check_rx = Some(rx);
        thread::spawn(move || {
            let project_refs: Vec<&str> = projects.iter().map(String::as_str).collect();
            let result = check_pr_destination(
                &raw,
                &offer.target(),
                &policy,
                &project_refs,
                Some(FolderReviewCopyQuery {
                    worktrees_root: &worktrees_root,
                    number: offer.number,
                    head_branch: &offer.head_branch,
                    head_commit: offer.head_oid.as_deref(),
                    agent_name: Some(&name)
                        .filter(|name| !name.is_empty())
                        .map(String::as_str),
                }),
            )
            .map(|check| {
                let folder = match check.state {
                    PrDestination::Free => PrFolder::Free,
                    PrDestination::Checkout => PrFolder::Checkout {
                        path: check.path.display().to_string(),
                    },
                };
                (folder, check.review_copy)
            });
            let _ = tx.send(PrCloneFolderAnswer {
                destination: raw,
                agent_name: name,
                edits,
                result,
            });
        });
    }

    /// Fold a landed folder check into the form that asked for it.
    pub(crate) fn drain_pr_clone_folder_check(&mut self) {
        let Some(rx) = self.pr_clone_check_rx.as_ref() else {
            return;
        };
        let answer = match rx.try_recv() {
            Ok(answer) => answer,
            Err(mpsc::TryRecvError::Empty) => return,
            Err(mpsc::TryRecvError::Disconnected) => {
                self.pr_clone_check_rx = None;
                let confirm_key = self.bindings.label_for(Action::Confirm);
                if let PromptState::CloneProject {
                    pull_request: Some(form),
                    ..
                } = &mut self.prompt
                {
                    form.checking = false;
                    form.check_purpose = PrFolderCheck::Open;
                    form.error = Some(
                        format!(
                            "The folder check stopped unexpectedly. Press {confirm_key} to check \
                             the folder again."
                        )
                        .into(),
                    );
                }
                self.mark_frame_dirty();
                return;
            }
        };
        self.pr_clone_check_rx = None;
        self.apply_pr_clone_folder_answer(answer);
        self.mark_frame_dirty();
    }

    /// Fold a check's answer into the form: an answer for a folder since edited
    /// is dropped, and one that changes the form waits for another press.
    pub(crate) fn apply_pr_clone_folder_answer(&mut self, answer: PrCloneFolderAnswer) {
        let confirm_key = self.bindings.label_for(Action::Confirm);
        let PromptState::CloneProject {
            destination,
            pull_request: Some(form),
            ..
        } = &mut self.prompt
        else {
            return;
        };
        form.checking = false;
        let was_pressed = std::mem::replace(&mut form.check_purpose, PrFolderCheck::Open)
            == PrFolderCheck::Submit;
        if destination.text.trim() != answer.destination {
            return;
        }
        let (folder, folder_outlook) = match answer.result {
            Ok(checked) => checked,
            Err(sentence) => {
                form.error = Some(sentence);
                return;
            }
        };
        form.error = None;
        let name = answer.agent_name;
        let folder_before = form.folder.clone();
        let outlook_before = form.outlook_for(&name);
        // A free folder is cloned fresh, so the offer's answer stands; a checkout
        // is told from the folder itself.
        match &folder {
            PrFolder::Free => {
                form.review_copy = form.offer.review_copy.clone();
                form.checked_review = None;
            }
            PrFolder::Checkout { .. } => {
                let outlook = folder_outlook.unwrap_or(ReviewCopyOutlook::Unknown);
                if name == form.head_branch() {
                    form.review_copy = outlook;
                    form.checked_review = None;
                } else {
                    form.checked_review = Some((name.clone(), outlook));
                }
            }
        }
        form.folder = folder;
        let outlook_after = form.outlook_for(&name);
        let folder_changed = folder_before != form.folder;
        let outlook_changed = outlook_before != outlook_after;
        if folder_changed || outlook_changed {
            form.review_copy_agreed = false;
        }
        let asks_now = review_copy_ask(&outlook_after);
        let repository = form.repository();
        let overtaken = answer.edits != form.edits;
        let go_ahead = was_pressed && !overtaken && !folder_changed && !outlook_changed;
        let said = if !was_pressed || go_ahead {
            None
        } else if overtaken {
            Some(format!(
                "The form changed while the folder was being checked, so nothing was sent. \
                 Press {confirm_key} again."
            ))
        } else if folder_changed {
            let lead = folder_change_lead(&form.folder, &repository);
            Some(match asks_now {
                Some(ask) => format!("{lead} {}", ask.replace("the confirm key", &confirm_key)),
                None => format!("{lead} Press {confirm_key} again to go ahead."),
            })
        } else {
            Some(match asks_now {
                Some(ask) => format!(
                    "The review copy answer for that folder changed. {}",
                    ask.replace("the confirm key", &confirm_key)
                ),
                None => format!(
                    "That folder no longer needs a review copy. Press {confirm_key} again to go \
                     ahead."
                ),
            })
        };
        if let Some(said) = said {
            self.set_info(said);
        }
        self.settle_pr_clone_focus();
        if go_ahead {
            self.send_pull_request_clone();
        }
    }

    /// A box that is no longer shown cannot keep focus: it moves on to the
    /// next stop that is.
    pub(crate) fn settle_pr_clone_focus(&mut self) {
        if let PromptState::CloneProject {
            focus,
            agent_name,
            pull_request: Some(form),
            ..
        } = &mut self.prompt
            && *focus == CloneProjectFocus::ReviewCopyCheckbox
            && !matches!(
                form.question_for(&agent_name.text),
                PrReviewQuestion::Needed(_)
            )
        {
            *focus = next_focus(
                &form.focus_ring(&agent_name.text),
                *focus,
                FocusStep::Forward,
            );
        }
    }

    /// The name, the folder or the box changed: the form forgets what the old
    /// value was told, and a press whose check is still out is overtaken.
    pub(crate) fn note_pr_clone_edit(&mut self, edit: PrEdit) {
        let confirm_key = self.bindings.label_for(Action::Confirm);
        if let PromptState::CloneProject {
            pull_request: Some(form),
            ..
        } = &mut self.prompt
        {
            match edit {
                PrEdit::Name => form.name_edited(),
                PrEdit::Folder => form.destination_edited(),
                PrEdit::Box => form.edits += 1,
            }
            if form.check_purpose == PrFolderCheck::Submit {
                form.error = Some(match edit {
                    PrEdit::Folder => format!(
                        "The folder changed, so nothing will be sent. Press {confirm_key} to \
                         check it again."
                    )
                    .into(),
                    PrEdit::Name | PrEdit::Box => format!(
                        "That changed while the folder was being checked, so nothing will be \
                         sent. Press {confirm_key} again."
                    )
                    .into(),
                });
            }
        }
        self.settle_pr_clone_focus();
    }

    /// Enter on the form: check what can be checked on screen, then ask the
    /// worker what the folder holds, and go ahead only if it still agrees.
    pub(crate) fn confirm_pull_request_clone(&mut self) {
        let confirm_key = self.bindings.label_for(Action::Confirm);
        let PromptState::CloneProject {
            pull_request: Some(form),
            ..
        } = &self.prompt
        else {
            return;
        };
        if form.checking {
            self.set_info(format!(
                "Still checking the folder. Press {confirm_key} again in a moment."
            ));
            return;
        }
        if self.pr_clone_blocked() {
            return;
        }
        self.spawn_pr_clone_folder_check(PrFolderCheck::Submit);
    }

    /// Whether the form now may not be sent, saying why: an empty or unusable
    /// name, an unagreed review copy, or a copy with no free name.
    fn pr_clone_blocked(&mut self) -> bool {
        let PromptState::CloneProject {
            agent_name,
            focus,
            pull_request: Some(form),
            ..
        } = &mut self.prompt
        else {
            return true;
        };
        let name = agent_name.text.trim().to_string();
        if name.is_empty() {
            self.set_error("Type a name for the agent, or cancel.");
            return true;
        }
        if !is_valid_agent_name(&name) {
            self.set_error(crate::git::invalid_agent_name_refusal(&name));
            return true;
        }
        match form.question_for(&name) {
            PrReviewQuestion::Needed(_) if !form.review_copy_agreed => {
                *focus = CloneProjectFocus::ReviewCopyCheckbox;
                self.set_error(
                    "This agent needs a separate review copy of the pull request. Tick Create a \
                     review copy to go ahead, or cancel.",
                );
                true
            }
            PrReviewQuestion::NoFreeName(message) => {
                self.set_error(Prose::from_segments(message));
                true
            }
            PrReviewQuestion::Needed(_) | PrReviewQuestion::None => false,
        }
    }

    /// The request the form would send for the fields as they stand: the
    /// target and no address, because the server builds the address again.
    pub(crate) fn pull_request_clone_command(&self) -> Option<Command> {
        let PromptState::CloneProject {
            destination,
            agent_name,
            pull_request: Some(form),
            ..
        } = &self.prompt
        else {
            return None;
        };
        let name = agent_name.text.trim();
        Some(Command::CloneProject {
            url: String::new(),
            path: destination.text.trim().to_string(),
            agent_name: Some(name.to_string()),
            random_name: false,
            pull_request: Some(form.offer.target()),
            add_existing: matches!(form.folder, PrFolder::Checkout { .. }),
            review_copy: form.agreement_for(name),
        })
    }

    /// Dispatch the clone or add from the form as it is now. An immediate
    /// refusal keeps it open; a start keeps what was typed as its draft.
    fn send_pull_request_clone(&mut self) {
        if self.pr_clone_blocked() {
            return;
        }
        let (Some(command), Some(awaiting)) =
            (self.pull_request_clone_command(), self.pr_clone_snapshot())
        else {
            return;
        };
        let draft = awaiting.draft.clone();
        match self.engine.apply(command) {
            Ok(reaction) => {
                let refused = matches!(
                    &reaction,
                    EventReaction::Status(update) if update.tone == StatusTone::Error
                );
                if !refused {
                    self.prompt = PromptState::None;
                    self.pr_clone_awaiting = Some(awaiting);
                    self.clone_draft = match &reaction {
                        EventReaction::Status(update) => update
                            .key
                            .clone()
                            .map(|op_id| CloneDraft { op_id, ..draft }),
                        _ => None,
                    };
                }
                self.apply_reaction(reaction);
            }
            Err(err) => self.set_error(format!("Could not start the clone: {err:#}")),
        }
    }

    /// The form as it stands, kept for the draft a worker refusal hands back
    /// and for a question only the server can ask about the request.
    pub(crate) fn pr_clone_snapshot(&self) -> Option<PrCloneAwaiting> {
        let PromptState::CloneProject {
            destination,
            destination_edited,
            start_folder,
            agent_name,
            pull_request: Some(form),
            ..
        } = &self.prompt
        else {
            return None;
        };
        Some(PrCloneAwaiting {
            form: (**form).clone(),
            draft: CloneDraft {
                op_id: String::new(),
                restorable: false,
                address: form.offer.address.clone(),
                destination: destination.text.clone(),
                destination_edited: *destination_edited,
                start_folder: start_folder.clone(),
                agent_name: agent_name.text.clone(),
                randomize_name: false,
                randomized_name: None,
                pull_request: Some(form.offer.clone()),
            },
            since: Instant::now(),
        })
    }

    /// Flip the form's review copy box. Focus follows, so a click is visibly
    /// acted on.
    pub(crate) fn toggle_pr_clone_review_copy(&mut self) {
        if let PromptState::CloneProject {
            focus,
            pull_request: Some(form),
            ..
        } = &mut self.prompt
        {
            *focus = CloneProjectFocus::ReviewCopyCheckbox;
            form.review_copy_agreed = !form.review_copy_agreed;
        }
        self.note_pr_clone_edit(PrEdit::Box);
    }

    /// Leave the form for the project picker, keeping the reference typed.
    pub(crate) fn choose_existing_project_from_clone_form(&mut self) {
        let PromptState::CloneProject {
            pull_request: Some(form),
            ..
        } = &self.prompt
        else {
            return;
        };
        self.pending_pr_reference = Some(form.reference.clone());
        self.pr_clone_check_rx = None;
        self.open_project_chooser_over(ProjectChooserIntent::FromPrReference, None);
    }

    /// The remembered clone this surface started, when `asked` is its pull request.
    /// The pull request ties it to a server final that comes under another key.
    fn awaiting_for(&mut self, asked: &PullRequestCloneTarget) -> Option<PrCloneAwaiting> {
        let fresh = self
            .pr_clone_awaiting
            .as_ref()
            .is_some_and(|held| held.since.elapsed() < PR_CLONE_AWAITING_BOUND);
        if !fresh {
            self.pr_clone_awaiting = None;
            return None;
        }
        if self
            .pr_clone_awaiting
            .as_ref()
            .is_some_and(|held| same_pull_request(&held.form.offer.target(), asked))
        {
            return self.pr_clone_awaiting.take();
        }
        None
    }

    /// Reopen the prompt or form for the server's question about this surface's
    /// clone, and return whether it did; another clone is left to the status line.
    pub(crate) fn reopen_pull_request_after_clone(&mut self, question: &ReviewCopyAsk) -> bool {
        let Some(asked) = &question.pull_request else {
            return false;
        };
        let project = match &question.project_id {
            Some(project_id) => {
                let Some(project) = self
                    .engine
                    .projects
                    .iter()
                    .find(|project| &project.id == project_id)
                    .cloned()
                else {
                    return false;
                };
                Some(project)
            }
            None => None,
        };
        let Some(held) = self.awaiting_for(asked) else {
            return false;
        };
        let facts = held.form.offer.clone();
        let typed_name = held.draft.agent_name.trim().to_string();
        let Some(project) = project else {
            self.reopen_pull_request_form_with(held, question);
            return true;
        };
        let request = CreateAgentRequest::PullRequest {
            project,
            host: facts.host,
            owner_repo: facts.owner_repo,
            number: facts.number,
            title: facts.title,
            state: facts.state,
            head_branch: facts.head_branch.clone(),
            custom_name: Some(if typed_name.is_empty() {
                dux_core::bidi::strip_bidi_controls(&facts.head_branch)
            } else {
                typed_name
            }),
            use_existing_branch: false,
            review_copy: ReviewCopyConsent::default(),
            ask_id: None,
            agents: Vec::new(),
            cloned: None,
        };
        self.reopen_name_prompt_for_review_copy(
            request,
            question.warned.clone(),
            question.warning.clone(),
        );
        true
    }

    /// Put the form back as it was sent, with the server's question in place of
    /// whatever it was told before, unticked.
    fn reopen_pull_request_form_with(&mut self, held: PrCloneAwaiting, question: &ReviewCopyAsk) {
        let PrCloneAwaiting {
            mut form, draft, ..
        } = held;
        // A refusal before anything was made names the reason and the copy it
        // asks about as `reason:copy_branch`, which an agreement must repeat.
        if let Some((reason, copy_branch)) = question.warned.split_once(':') {
            let outlook = ReviewCopyOutlook::Needed {
                reason: reason.to_string(),
                branch: form.offer.head_branch.clone(),
                copy_branch: copy_branch.to_string(),
                warning: question.warning.clone(),
            };
            if draft.agent_name.trim() == form.head_branch() {
                form.review_copy = outlook;
            } else {
                form.checked_review = Some((draft.agent_name.trim().to_string(), outlook));
            }
        }
        form.review_copy_agreed = false;
        form.checking = false;
        form.check_purpose = PrFolderCheck::Open;
        form.error = None;
        let mut agent_name = TextInput::new().with_char_map(agent_name_char_map);
        agent_name.set_text(draft.agent_name);
        self.input_target = InputTarget::None;
        self.fullscreen_overlay = FullscreenOverlay::None;
        self.prompt = PromptState::CloneProject {
            address: TextInput::with_text(form.offer.address.clone()),
            destination: TextInput::with_text(draft.destination),
            destination_edited: draft.destination_edited,
            start_folder: draft.start_folder,
            agent_name,
            randomize_name: false,
            randomized_name: None,
            focus: CloneProjectFocus::ReviewCopyCheckbox,
            pull_request: Some(Box::new(form)),
        };
    }

    pub(super) fn handle_clone_project_prompt_key(&mut self, key: KeyEvent) -> Option<bool> {
        let PromptState::CloneProject { focus, .. } = &self.prompt else {
            return None;
        };
        let focus = *focus;
        // Off a text field, Space and Enter act on what has focus.
        let checkbox_focused = matches!(
            focus,
            CloneProjectFocus::RandomizedNameCheckbox
                | CloneProjectFocus::ReviewCopyCheckbox
                | CloneProjectFocus::ChooseExisting
        );
        let action = if binding_lookup_is_suppressed(
            key,
            if checkbox_focused {
                crate::app::modal::TextFieldFocus::Elsewhere
            } else {
                crate::app::modal::TextFieldFocus::Field
            },
            self.extended_keys,
        ) {
            None
        } else {
            self.bindings.lookup(&key, BindingScope::Dialog)
        };
        match modal_key_step(
            action,
            key,
            if checkbox_focused {
                crate::app::modal::TextFieldFocus::Elsewhere
            } else {
                crate::app::modal::TextFieldFocus::Field
            },
        ) {
            ModalKeyStep::Close => {
                self.prompt = PromptState::None;
                self.pr_clone_check_rx = None;
            }
            ModalKeyStep::Confirm if focus == CloneProjectFocus::ChooseExisting => {
                self.choose_existing_project_from_clone_form();
            }
            ModalKeyStep::Confirm => self.confirm_clone_project(),
            ModalKeyStep::MoveFocus(direction) => self.focus_next_clone_project_control(direction),
            ModalKeyStep::ActivateFocus => match focus {
                CloneProjectFocus::RandomizedNameCheckbox => self.toggle_clone_randomized_name(),
                CloneProjectFocus::ReviewCopyCheckbox => self.toggle_pr_clone_review_copy(),
                CloneProjectFocus::ChooseExisting => self.choose_existing_project_from_clone_form(),
                CloneProjectFocus::Address
                | CloneProjectFocus::Destination
                | CloneProjectFocus::AgentName => {}
            },
            ModalKeyStep::FallThroughToField => {
                self.edit_clone_field(|input| {
                    input.handle_key(key);
                });
            }
        }
        Some(false)
    }

    /// Edit the clone form's focused text field (nothing while a checkbox has
    /// focus). Typing the address re-derives the destination until the user edits it.
    pub(super) fn edit_clone_field(&mut self, edit: impl FnOnce(&mut TextInput)) {
        let github_hosts = self.engine.clone_github_hosts();
        let PromptState::CloneProject {
            address,
            destination,
            destination_edited,
            start_folder,
            agent_name,
            focus,
            pull_request,
            ..
        } = &mut self.prompt
        else {
            return;
        };
        // What the pull request's form must forget when a field changes.
        let mut changed = None;
        match *focus {
            CloneProjectFocus::Address if pull_request.is_some() => {}
            CloneProjectFocus::Address => {
                let before = address.text.clone();
                edit(address);
                if address.text != before && !*destination_edited {
                    destination.set_text(super::sessions::clone_destination_for(
                        start_folder,
                        &address.text,
                        &github_hosts,
                    ));
                }
            }
            CloneProjectFocus::Destination => {
                let before = destination.text.clone();
                edit(destination);
                if destination.text != before {
                    *destination_edited = true;
                    changed = Some(PrEdit::Folder);
                }
            }
            CloneProjectFocus::AgentName => {
                let before = agent_name.text.clone();
                edit(agent_name);
                if agent_name.text != before {
                    changed = Some(PrEdit::Name);
                }
            }
            CloneProjectFocus::RandomizedNameCheckbox
            | CloneProjectFocus::ReviewCopyCheckbox
            | CloneProjectFocus::ChooseExisting => {}
        }
        if let (Some(edit), Some(_)) = (changed, pull_request) {
            self.note_pr_clone_edit(edit);
        }
    }

    fn focus_next_clone_project_control(&mut self, direction: FocusStep) {
        if let PromptState::CloneProject {
            focus,
            agent_name,
            pull_request,
            ..
        } = &mut self.prompt
        {
            // The pull-request form has no address stop and no random-name box;
            // the stops it adds are present only while they mean something.
            *focus = match pull_request {
                Some(form) => next_focus(&form.focus_ring(&agent_name.text), *focus, direction),
                None => next_focus(
                    &[
                        (CloneProjectFocus::Address, true),
                        (CloneProjectFocus::Destination, true),
                        (CloneProjectFocus::AgentName, true),
                        (CloneProjectFocus::RandomizedNameCheckbox, true),
                    ],
                    *focus,
                    direction,
                ),
            };
        }
    }

    /// Flip the random-name box, filling the name with a fresh pet name when it
    /// turns on and clearing it only if unchanged; focus follows the click.
    pub(super) fn toggle_clone_randomized_name(&mut self) {
        if let PromptState::CloneProject {
            agent_name,
            randomize_name,
            randomized_name,
            focus,
            ..
        } = &mut self.prompt
        {
            *focus = CloneProjectFocus::RandomizedNameCheckbox;
            flip_randomized_name(agent_name, randomize_name, randomized_name);
        }
    }

    pub(super) fn set_clone_cursor_from_mouse(&mut self, field: CloneProjectFocus, column: u16) {
        let OverlayMouseLayout::CloneProject {
            address,
            destination,
            agent_name,
            ..
        } = self.overlay_layout.active
        else {
            return;
        };
        if let PromptState::CloneProject {
            address: address_input,
            destination: destination_input,
            agent_name: agent_name_input,
            focus,
            ..
        } = &mut self.prompt
        {
            let (input, area) = match field {
                CloneProjectFocus::Address => match address {
                    Some(area) => (address_input, area),
                    None => return,
                },
                CloneProjectFocus::Destination => (destination_input, destination),
                CloneProjectFocus::AgentName => (agent_name_input, agent_name),
                CloneProjectFocus::RandomizedNameCheckbox
                | CloneProjectFocus::ReviewCopyCheckbox
                | CloneProjectFocus::ChooseExisting => return,
            };
            // The single-line renderer pads by one leading space.
            input.cursor =
                cursor_from_single_line_click(&input.text, input.cursor, area, 1, column);
            *focus = field;
        }
    }
}

/// The question a review-copy answer leaves for the user, worded with "the
/// confirm key" for the caller to name; `None` when it asks nothing.
fn review_copy_ask(outlook: &ReviewCopyOutlook) -> Option<&'static str> {
    match outlook {
        ReviewCopyOutlook::Needed { .. } => Some(
            "Tick Create a review copy, or type another name, then press the confirm key again.",
        ),
        ReviewCopyOutlook::NoFreeName { .. } => {
            Some("Every name a review copy could take is taken. Type another name.")
        }
        ReviewCopyOutlook::NotNeeded | ReviewCopyOutlook::Unknown => None,
    }
}

/// What the form now does with the folder the check just classified.
fn folder_change_lead(folder: &PrFolder, repository: &str) -> String {
    if matches!(folder, PrFolder::Checkout { .. }) {
        format!(
            "That folder already holds a checkout of {repository}, so the form now adds it as a \
             project instead of cloning."
        )
    } else {
        format!("That folder holds nothing of {repository} now, so the form now clones into it.")
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::app::NameNewAgentFocus;
    use crate::app::test_support::*;
    use crate::numeric::usize_to_u16_wrapping;
    use crossterm::event::{KeyCode, MouseButton, MouseEventKind};
    use dux_core::engine::InFlightKey;
    use ratatui::backend::TestBackend;
    use tempfile::tempdir;

    #[test]
    fn clone_command_opens_a_form_whose_destination_follows_the_address() {
        let start = tempdir().expect("start folder");
        let mut app = app_with_start_folder(start.path());

        app.execute_command("clone-project").unwrap();
        let (address, destination, _, focus) = clone_prompt_fields(&app);
        assert_eq!(address, "");
        assert_eq!(destination, format!("{}/", start.path().display()));
        assert_eq!(focus, CloneProjectFocus::Address);

        app.handle_paste("git@github.com:acme/wid");
        let (_, destination, _, _) = clone_prompt_fields(&app);
        assert_eq!(destination, format!("{}/wid", start.path().display()));

        type_text(&mut app, "get.git");
        let (address, destination, _, _) = clone_prompt_fields(&app);
        assert_eq!(address, "git@github.com:acme/widget.git");
        assert_eq!(destination, format!("{}/widget", start.path().display()));
    }

    #[test]
    fn clone_destination_stops_following_the_address_once_edited() {
        let start = tempdir().expect("start folder");
        let mut app = app_with_start_folder(start.path());
        app.execute_command("clone-project").unwrap();
        type_text(&mut app, "https://example.com/acme/widget");

        tap(&mut app, KeyCode::Tab);
        type_text(&mut app, "-mine");
        tap(&mut app, KeyCode::BackTab);
        type_text(&mut app, ".git");

        let (_, destination, _, focus) = clone_prompt_fields(&app);
        assert_eq!(focus, CloneProjectFocus::Address);
        assert_eq!(
            destination,
            format!("{}/widget-mine", start.path().display())
        );
    }

    #[test]
    fn clone_form_tab_order_and_space_on_the_checkbox() {
        let start = tempdir().expect("start folder");
        let mut app = app_with_start_folder(start.path());

        // With random names on by default the box starts ticked and the name
        // filled.
        app.engine
            .config
            .defaults
            .enable_randomized_pet_name_by_default = true;
        app.execute_command("clone-project").unwrap();
        let PromptState::CloneProject {
            randomize_name,
            agent_name,
            ..
        } = &app.prompt
        else {
            panic!("expected the clone form, got {:?}", app.prompt);
        };
        assert!(*randomize_name);
        assert_ne!(agent_name.text, "");
        tap(&mut app, KeyCode::Esc);

        app.engine
            .config
            .defaults
            .enable_randomized_pet_name_by_default = false;
        app.execute_command("clone-project").unwrap();

        let mut seen = Vec::new();
        for _ in 0..4 {
            tap(&mut app, KeyCode::Tab);
            seen.push(clone_prompt_fields(&app).3);
        }
        assert_eq!(
            seen,
            vec![
                CloneProjectFocus::Destination,
                CloneProjectFocus::AgentName,
                CloneProjectFocus::RandomizedNameCheckbox,
                CloneProjectFocus::Address,
            ]
        );
        tap(&mut app, KeyCode::BackTab);
        assert_eq!(
            clone_prompt_fields(&app).3,
            CloneProjectFocus::RandomizedNameCheckbox
        );

        // Space toggles the box and fills the name, then clears it again.
        tap(&mut app, KeyCode::Char(' '));
        assert_ne!(clone_prompt_fields(&app).2, "");
        tap(&mut app, KeyCode::Char(' '));
        assert_eq!(clone_prompt_fields(&app).2, "");

        // In a text field the same key is a typed space.
        tap(&mut app, KeyCode::Tab);
        type_text(&mut app, "a b");
        assert_eq!(clone_prompt_fields(&app).0, "a b");

        // The pull request's form has no address stop and no random-name box;
        // the review copy box is a stop only while it is shown, and the way to
        // an existing project only while a project exists.
        tap(&mut app, KeyCode::Esc);
        open_pr_clone_form(
            &mut app,
            pr_offer(
                "fix-docs",
                dux_core::status_text::ReviewCopyOutlook::NotNeeded,
            ),
        );
        let mut seen = Vec::new();
        for _ in 0..3 {
            tap(&mut app, KeyCode::Tab);
            seen.push(clone_prompt_fields(&app).3);
        }
        assert_eq!(
            seen,
            vec![
                CloneProjectFocus::AgentName,
                CloneProjectFocus::ChooseExisting,
                CloneProjectFocus::Destination,
            ]
        );
        tap(&mut app, KeyCode::Esc);
        app.engine.projects.clear();
        open_pr_clone_form(
            &mut app,
            pr_offer(
                "fix-docs",
                dux_core::status_text::ReviewCopyOutlook::NotNeeded,
            ),
        );
        tap(&mut app, KeyCode::Tab);
        tap(&mut app, KeyCode::Tab);
        assert_eq!(
            clone_prompt_fields(&app).3,
            CloneProjectFocus::Destination,
            "with no project there is nothing to choose"
        );
    }

    #[test]
    #[expect(
        clippy::too_many_lines,
        reason = "one scenario walked in order on one app, each step asserting on the state the previous step left"
    )]
    fn clone_form_enter_dispatches_and_closes_a_refusal_keeps_it_open_and_a_failed_clone_hands_it_back()
     {
        let start = dux_core::test_scratch::ScratchDir::new();
        let mut app = app_with_start_folder(start.path());
        app.execute_command("clone-project").unwrap();

        // An empty address is refused and the form stays for a correction.
        tap(&mut app, KeyCode::Enter);
        assert!(matches!(app.prompt, PromptState::CloneProject { .. }));
        assert_eq!(app.status.tone(), crate::statusline::StatusTone::Error);

        // A local path that is no repository still starts the clone (git is
        // what refuses it, later), from any field.
        type_text(
            &mut app,
            &format!("{}/no-such-remote", start.path().display()),
        );
        tap(&mut app, KeyCode::Tab);
        tap(&mut app, KeyCode::Enter);
        assert!(matches!(app.prompt, PromptState::None));
        let destination = start
            .path()
            .canonicalize()
            .expect("canonical start folder")
            .join("no-such-remote");
        let key = InFlightKey::Clone(destination);
        assert!(app.engine.is_in_flight(&key));

        // The clone's final ends the git it ran, so nothing outlives the
        // test's folder: git refuses a source that is no repository.
        drain_until(&mut app, "clone operation to leave in-flight", |app| {
            !app.engine.is_in_flight(&key)
        });
        assert!(!app.engine.is_in_flight(&key), "the clone is still running");
        assert_eq!(app.status.tone(), crate::statusline::StatusTone::Error);
        assert!(
            matches!(app.prompt, PromptState::None),
            "a failed clone does not reopen the form by itself"
        );

        // The next open hands back what the failed clone was given.
        let typed = |app: &App| match &app.prompt {
            PromptState::CloneProject {
                address,
                destination,
                agent_name,
                randomize_name,
                ..
            } => (
                address.text.clone(),
                destination.text.clone(),
                agent_name.text.clone(),
                *randomize_name,
            ),
            other => panic!("expected the clone form, got {other:?}"),
        };
        app.execute_command("clone-project").unwrap();
        let (address, destination, _, _) = typed(&app);
        assert_eq!(
            address,
            format!("{}/no-such-remote", start.path().display())
        );
        assert_eq!(
            destination,
            format!("{}/no-such-remote", start.path().display())
        );

        // A fresh submit replaces it: the worker refuses a destination that
        // is not empty, and the next open has this submit's fields, the
        // destination still the user's own rather than following the address.
        let taken = start.path().join("no-such-remote-taken");
        std::fs::create_dir(&taken).unwrap();
        std::fs::write(taken.join("file"), "x").unwrap();
        tap(&mut app, KeyCode::Tab);
        type_text(&mut app, "-taken");
        tap(&mut app, KeyCode::Tab);
        type_text(&mut app, "named");
        tap(&mut app, KeyCode::Tab);
        tap(&mut app, KeyCode::Char(' '));
        let submitted = typed(&app);
        tap(&mut app, KeyCode::Enter);
        assert!(matches!(app.prompt, PromptState::None));
        let key = InFlightKey::Clone(taken.canonicalize().unwrap());
        drain_until(&mut app, "clone operation to leave in-flight", |app| {
            !app.engine.is_in_flight(&key)
        });
        assert!(!app.engine.is_in_flight(&key), "the clone is still running");
        app.execute_command("clone-project").unwrap();
        assert_eq!(typed(&app), submitted);
        type_text(&mut app, "x");
        assert_eq!(
            typed(&app).1,
            format!("{}/no-such-remote-taken", start.path().display())
        );
        tap(&mut app, KeyCode::Backspace);

        // A clone that succeeds leaves nothing to hand back. Its worker's
        // answer is swapped for a success, since a real one goes on to start
        // an agent's provider.
        tap(&mut app, KeyCode::Enter);
        assert!(matches!(app.prompt, PromptState::None));
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(10);
        let succeeded = loop {
            let remaining = deadline.saturating_duration_since(std::time::Instant::now());
            match app.engine.worker_rx.recv_timeout(remaining) {
                Ok(dux_core::worker::WorkerEvent::RepositoryCloned {
                    status_op_id,
                    path,
                    agent_name,
                    ..
                }) => {
                    break dux_core::worker::WorkerEvent::RepositoryCloned {
                        status_op_id,
                        path,
                        agent_name,
                        repository_key: None,
                        mode: dux_core::clone_project::CloneMode::Clone,
                        result: Ok(dux_core::clone_project::ClonedRepository {
                            address: "/srv/remote.git".to_string(),
                            branch: "main".to_string(),
                            leading_branch: "main".to_string(),
                            leading_branch_guess: None,
                            name_taken: false,
                            pull_request: None,
                        }),
                    };
                }
                Ok(other) => app.engine.worker_tx.send(other).unwrap(),
                Err(err) => panic!("the clone never answered: {err}"),
            }
        };
        app.engine.worker_tx.send(succeeded).unwrap();
        drain_until(
            &mut app,
            "clone and agent creation to leave in-flight",
            |app| {
                !app.engine.is_in_flight(&key)
                    && !app.engine.is_in_flight(&InFlightKey::CreateAgent)
            },
        );
        assert!(!app.engine.is_in_flight(&InFlightKey::CreateAgent));
        app.execute_command("clone-project").unwrap();
        assert_eq!(typed(&app).0, "");

        // The same form for a pull request no project has the repository of.
        // Enter asks a worker what the folder holds, and an unchanged answer
        // goes ahead as a request naming the pull request and carrying no
        // address. GitHub integration is off in this fixture, so the engine
        // refuses it at once, which keeps the form for a correction.
        tap(&mut app, KeyCode::Esc);
        let offer = pr_offer(
            "fix-docs",
            dux_core::status_text::ReviewCopyOutlook::NotNeeded,
        );
        open_pr_clone_form(&mut app, offer.clone());
        let (address, destination, name, focus) = clone_prompt_fields(&app);
        assert_eq!(address, "https://github.com/acme/widget.git");
        assert_eq!(destination, format!("{}/widget", start.path().display()));
        assert_eq!(name, "fix-docs");
        assert_eq!(focus, CloneProjectFocus::Destination);
        tap(&mut app, KeyCode::Enter);
        settle_pr_clone_check(&mut app);
        assert!(matches!(app.prompt, PromptState::CloneProject { .. }));
        assert_eq!(app.status.tone(), crate::statusline::StatusTone::Error);
        let Some(dux_core::engine::Command::CloneProject {
            url,
            path,
            agent_name,
            random_name,
            pull_request,
            add_existing,
            review_copy,
        }) = app.pull_request_clone_command()
        else {
            panic!("the form builds a clone request");
        };
        assert_eq!(url, "", "the server builds the address, never the client");
        assert_eq!(path, destination);
        assert_eq!(agent_name.as_deref(), Some("fix-docs"));
        assert!(!random_name && !add_existing);
        assert_eq!(
            pull_request,
            Some(dux_core::pr_reference::PullRequestCloneTarget {
                host: "github.com".to_string(),
                owner_repo: "acme/widget".to_string(),
                number: 3,
            })
        );
        assert_eq!(
            review_copy,
            dux_core::clone_project::UpfrontReviewCopy::default()
        );

        // A press whose check finds a checkout switches the form to the add
        // and waits for another press, so the user agrees to what will run.
        let held = checkout_of(&app);
        apply_pr_answer(
            &mut app,
            crate::app::pr_clone::PrFolderCheck::Submit,
            Ok((
                held.clone(),
                Some(dux_core::status_text::ReviewCopyOutlook::NotNeeded),
            )),
        );
        assert_eq!(pr_form(&app).folder, held);
        assert_eq!(
            app.status.tone(),
            crate::statusline::StatusTone::Info,
            "the switch is said, and nothing was sent"
        );
        assert!(app.status.text().contains("adds it as a project"));
        assert!(matches!(
            app.pull_request_clone_command(),
            Some(dux_core::engine::Command::CloneProject {
                add_existing: true,
                ..
            })
        ));
        // The same answer again is what the press agreed to: it goes ahead.
        apply_pr_answer(
            &mut app,
            crate::app::pr_clone::PrFolderCheck::Submit,
            Ok((
                held,
                Some(dux_core::status_text::ReviewCopyOutlook::NotNeeded),
            )),
        );
        assert_eq!(app.status.tone(), crate::statusline::StatusTone::Error);
        // A check that refuses the folder says why in the form and sends nothing.
        apply_pr_answer(
            &mut app,
            crate::app::pr_clone::PrFolderCheck::Submit,
            Err("That folder is taken.".into()),
        );
        assert_eq!(
            pr_form(&app).error.as_deref(),
            Some("That folder is taken.")
        );

        // A refused attempt hands the form back for the same pull request only.
        tap(&mut app, KeyCode::Esc);
        app.clone_draft = Some(crate::app::CloneDraft {
            op_id: "op".to_string(),
            restorable: true,
            address: offer.address.clone(),
            destination: "/srv/mine/widget".to_string(),
            destination_edited: true,
            start_folder: start.path().to_path_buf(),
            agent_name: "mine".to_string(),
            randomize_name: false,
            randomized_name: None,
            pull_request: Some(offer.clone()),
        });
        app.execute_command("clone-project").unwrap();
        assert_eq!(
            clone_prompt_fields(&app).0,
            "",
            "the plain form never takes a pull request's draft"
        );
        tap(&mut app, KeyCode::Esc);
        let mut other = offer.clone();
        other.number = 4;
        open_pr_clone_form(&mut app, other);
        let (_, destination, name, _) = clone_prompt_fields(&app);
        assert_eq!(destination, format!("{}/widget", start.path().display()));
        assert_eq!(name, "fix-docs", "another pull request opens fresh");
        tap(&mut app, KeyCode::Esc);
        open_pr_clone_form(&mut app, offer);
        let (_, destination, name, _) = clone_prompt_fields(&app);
        assert_eq!(
            (destination.as_str(), name.as_str()),
            ("/srv/mine/widget", "mine")
        );
    }

    #[test]
    fn a_review_copy_the_offer_says_is_needed_blocks_the_button_until_it_is_ticked() {
        let start = tempdir().expect("start folder");
        let mut app = app_with_start_folder(start.path());
        open_pr_clone_form(&mut app, pr_offer("fix-docs", needed_outlook()));

        // The warning and an unticked box are on screen while the name is the
        // pull request's branch.
        let mut terminal = ratatui::Terminal::new(TestBackend::new(120, 50)).expect("terminal");
        terminal.draw(|frame| app.render(frame)).expect("render");
        let screen: String = terminal
            .backend()
            .buffer()
            .content()
            .iter()
            .map(ratatui::buffer::Cell::symbol)
            .collect();
        assert!(screen.contains("Create a review copy"), "the box is shown");
        assert!(screen.contains("will be checked out in the project folder"));
        let OverlayMouseLayout::CloneProject {
            review_copy_checkbox: Some(box_),
            ..
        } = app.overlay_layout.active
        else {
            panic!("the box publishes a click target");
        };

        // Enter is refused and nothing is asked of the folder.
        tap(&mut app, KeyCode::Enter);
        assert!(
            app.pr_clone_check_rx.is_none(),
            "no check, so nothing is sent"
        );
        assert_eq!(app.status.tone(), crate::statusline::StatusTone::Error);
        assert_eq!(
            clone_prompt_fields(&app).3,
            CloneProjectFocus::ReviewCopyCheckbox
        );

        // Ticking it, by a click, makes the request carry exactly what was shown.
        app.handle_mouse(mouse(
            MouseEventKind::Down(MouseButton::Left),
            box_.rect.x,
            box_.rect.y,
        ));
        assert!(pr_form(&app).review_copy_agreed);
        let Some(dux_core::engine::Command::CloneProject { review_copy, .. }) =
            app.pull_request_clone_command()
        else {
            panic!("the form builds a clone request");
        };
        assert_eq!(
            review_copy,
            dux_core::clone_project::UpfrontReviewCopy {
                agreed: true,
                reason: Some("busy".to_string()),
                branch: Some("fix-docs-review".to_string()),
                by_flag: false,
            }
        );
        tap(&mut app, KeyCode::Enter);
        assert!(app.pr_clone_check_rx.is_some(), "now the folder is checked");
        settle_pr_clone_check(&mut app);

        // A name typed away from the branch hides the question and the
        // agreement; typing the branch back asks again, unticked.
        tap(&mut app, KeyCode::BackTab);
        type_text(&mut app, "x");
        assert!(matches!(
            pr_form(&app).question_for(&clone_prompt_fields(&app).2),
            crate::app::PrReviewQuestion::None
        ));
        let Some(dux_core::engine::Command::CloneProject { review_copy, .. }) =
            app.pull_request_clone_command()
        else {
            panic!("the form builds a clone request");
        };
        assert!(!review_copy.agreed, "a hidden question is not agreed to");
        tap(&mut app, KeyCode::Backspace);
        assert!(matches!(
            pr_form(&app).question_for(&clone_prompt_fields(&app).2),
            crate::app::PrReviewQuestion::Needed(_)
        ));
        assert!(!pr_form(&app).review_copy_agreed);

        // A folder check that finds the copy needed for another reason switches
        // the question and unticks it.
        tap(&mut app, KeyCode::Char(' '));
        assert!(
            !pr_form(&app).review_copy_agreed,
            "Space types in the name field"
        );
        app.toggle_pr_clone_review_copy();
        assert!(pr_form(&app).review_copy_agreed);
        let held = checkout_of(&app);
        apply_pr_answer(
            &mut app,
            crate::app::pr_clone::PrFolderCheck::Open,
            Ok((
                held,
                Some(dux_core::status_text::ReviewCopyOutlook::NotNeeded),
            )),
        );
        assert!(!pr_form(&app).review_copy_agreed);
    }

    #[test]
    fn a_pull_request_with_no_free_review_copy_name_blocks_the_button_until_another_name_is_typed()
    {
        let start = tempdir().expect("start folder");
        let mut app = app_with_start_folder(start.path());
        open_pr_clone_form(
            &mut app,
            pr_offer(
                "fix-docs",
                dux_core::status_text::ReviewCopyOutlook::NoFreeName {
                    reason: "busy".to_string(),
                    branch: "fix-docs".to_string(),
                    message: dux_core::prose::Prose::new()
                        .text("Every review name for ")
                        .quoted("fix-docs")
                        .text(" is taken.")
                        .into_segments(),
                },
            ),
        );
        tap(&mut app, KeyCode::Enter);
        assert!(app.pr_clone_check_rx.is_none(), "nothing is sent");
        assert_eq!(
            app.status.text(),
            "Every review name for \"fix-docs\" is taken."
        );

        tap(&mut app, KeyCode::Tab);
        type_text(&mut app, "-2");
        tap(&mut app, KeyCode::Enter);
        assert!(app.pr_clone_check_rx.is_some(), "another name goes ahead");
    }

    #[test]
    fn the_no_free_review_copy_name_refusal_draws_its_names_as_chips() {
        use dux_core::prose::ProseSegment;

        let start = tempdir().expect("start folder");
        let mut app = app_with_start_folder(start.path());
        open_pr_clone_form(
            &mut app,
            pr_offer(
                "fix-docs",
                dux_core::status_text::ReviewCopyOutlook::NoFreeName {
                    reason: "busy".to_string(),
                    branch: "fix-docs".to_string(),
                    message: dux_core::prose::Prose::new()
                        .text("Every review name for ")
                        .quoted("fix-docs")
                        .text(" is taken.")
                        .into_segments(),
                },
            ),
        );
        tap(&mut app, KeyCode::Enter);
        let (_, _, status_text) = app
            .status
            .most_recent_tui_status()
            .expect("the refusal is on the status line");
        let prose = status_text
            .prose()
            .expect("the refusal keeps its prose segments");
        assert!(
            prose.segments().contains(&ProseSegment::Name {
                name: "fix-docs".into(),
                quoted: true,
            }),
            "the name is a chip, not a quoted word: {:?}",
            prose.segments()
        );
        let spans = crate::app::components::prose_spans(
            prose,
            ratatui::style::Style::default(),
            &app.theme,
        );
        let rendered: String = spans.iter().map(|span| span.content.as_ref()).collect();
        assert!(
            !rendered.contains('"'),
            "the status line draws the name in the chip, not in straight quotes: {rendered}"
        );
    }

    /// A review-copy ask for the pull request of `pr_offer`, as the server
    /// puts it on a final: naming the project a clone or add left behind
    /// without an agent when it made one, and naming none when it refused
    /// before making any.
    fn pr_review_copy_final(
        key: &str,
        project_id: Option<String>,
    ) -> dux_core::engine::StatusUpdate {
        let mut update = dux_core::engine::StatusUpdate::keyed(
            key,
            crate::statusline::StatusTone::Error,
            "The server's sentence about the review copy.",
        );
        update.ask = Some(dux_core::status_text::StatusAsk::ReviewCopy(Box::new(
            dux_core::status_text::ReviewCopyAsk {
                warned: "busy:fix-docs-review".to_string(),
                warning: dux_core::prose::Prose::new()
                    .text("Branch ")
                    .quoted("fix-docs")
                    .text(" is in use.")
                    .into_segments(),
                request: None,
                by_flag: false,
                project_id,
                pull_request: Some(
                    pr_offer(
                        "fix-docs",
                        dux_core::status_text::ReviewCopyOutlook::Unknown,
                    )
                    .target(),
                ),
            },
        )));
        update
    }

    #[test]
    fn a_clone_that_kept_its_project_for_want_of_a_review_copy_answer_reopens_the_name_prompt() {
        let start = tempdir().expect("start folder");
        let mut app = app_with_start_folder(start.path());
        let project = app.engine.projects[0].clone();
        open_pr_clone_form(
            &mut app,
            pr_offer(
                "fix-docs",
                dux_core::status_text::ReviewCopyOutlook::Unknown,
            ),
        );
        // The clone started; its own answer then succeeded, which settles the
        // draft the worker would have handed back.
        app.pr_clone_awaiting = app.pr_clone_snapshot();
        app.clone_draft = None;
        app.prompt = PromptState::None;

        // The create the clone handed off to answers under a key of its own.
        app.apply_reaction(dux_core::engine::EventReaction::Status(
            pr_review_copy_final("the-creates-own-key", Some(project.id.clone())),
        ));

        match &app.prompt {
            PromptState::NameNewAgent {
                request:
                    CreateAgentRequest::PullRequest {
                        project: asked_project,
                        number,
                        head_branch,
                        custom_name,
                        ..
                    },
                review_copy: Some(question),
                focus,
                ..
            } => {
                assert_eq!(asked_project.id, project.id);
                assert_eq!((*number, head_branch.as_str()), (3, "fix-docs"));
                assert_eq!(custom_name.as_deref(), Some("fix-docs"));
                assert_eq!(question.warned, "busy:fix-docs-review");
                assert!(!question.agreed);
                assert_eq!(*focus, NameNewAgentFocus::ReviewCopyCheckbox);
            }
            other => panic!("expected the name prompt with the question, got {other:?}"),
        }
        assert_eq!(
            app.status.text(),
            "The server's sentence about the review copy.",
            "the status line still carries the sentence"
        );

        // The record is spent, so the same question again is left to the line.
        app.prompt = PromptState::None;
        app.apply_reaction(dux_core::engine::EventReaction::Status(
            pr_review_copy_final("another-key", Some(project.id)),
        ));
        assert!(matches!(app.prompt, PromptState::None));
    }

    #[test]
    fn a_clone_the_server_refused_for_want_of_a_review_copy_answer_reopens_the_form_with_the_question()
     {
        let start = tempdir().expect("start folder");
        let mut app = app_with_start_folder(start.path());
        open_pr_clone_form(
            &mut app,
            pr_offer(
                "fix-docs",
                dux_core::status_text::ReviewCopyOutlook::NotNeeded,
            ),
        );
        let sent_from = clone_prompt_fields(&app).1;
        app.pr_clone_awaiting = app.pr_clone_snapshot();
        app.prompt = PromptState::None;

        // Nothing was cloned or added, so the final names no project.
        app.apply_reaction(dux_core::engine::EventReaction::Status(
            pr_review_copy_final("the-clones-key", None),
        ));

        let (_, destination, name, focus) = clone_prompt_fields(&app);
        assert_eq!((destination, name.as_str()), (sent_from, "fix-docs"));
        assert_eq!(focus, CloneProjectFocus::ReviewCopyCheckbox);
        assert!(!pr_form(&app).review_copy_agreed, "unticked");
        // Ticking it makes the request carry the reason and copy branch the
        // refusal named.
        app.toggle_pr_clone_review_copy();
        let Some(dux_core::engine::Command::CloneProject { review_copy, .. }) =
            app.pull_request_clone_command()
        else {
            panic!("the form builds a clone request");
        };
        assert_eq!(
            review_copy,
            dux_core::clone_project::UpfrontReviewCopy {
                agreed: true,
                reason: Some("busy".to_string()),
                branch: Some("fix-docs-review".to_string()),
                by_flag: false,
            }
        );
    }

    #[test]
    fn a_name_typed_like_a_review_copy_is_asked_about_before_the_clone() {
        let start = tempdir().expect("start folder");
        let mut app = app_with_start_folder(start.path());
        open_pr_clone_form(
            &mut app,
            pr_offer(
                "fix-docs",
                dux_core::status_text::ReviewCopyOutlook::NotNeeded,
            ),
        );
        tap(&mut app, KeyCode::Tab);
        type_text(&mut app, "-review");
        assert_eq!(clone_prompt_fields(&app).2, "fix-docs-review");
        assert!(matches!(
            pr_form(&app).question_for("fix-docs-review"),
            crate::app::PrReviewQuestion::Needed(_)
        ));
        // Enter is refused until the box is ticked, and the agreement names
        // the typed name as the copy.
        tap(&mut app, KeyCode::Enter);
        assert!(app.pr_clone_check_rx.is_none(), "nothing is sent");
        assert_eq!(
            clone_prompt_fields(&app).3,
            CloneProjectFocus::ReviewCopyCheckbox
        );
        app.toggle_pr_clone_review_copy();
        let Some(dux_core::engine::Command::CloneProject { review_copy, .. }) =
            app.pull_request_clone_command()
        else {
            panic!("the form builds a clone request");
        };
        assert_eq!(
            (review_copy.reason.as_deref(), review_copy.branch.as_deref()),
            (Some("typed"), Some("fix-docs-review"))
        );
        // Any other name needs no question.
        tap(&mut app, KeyCode::BackTab);
        tap(&mut app, KeyCode::Backspace);
        assert!(matches!(
            pr_form(&app).question_for(&clone_prompt_fields(&app).2),
            crate::app::PrReviewQuestion::None
        ));

        // In a checkout the folder says whether a branch of that name exists.
        let held = checkout_of(&app);
        type_text(&mut app, "w");
        apply_pr_answer(
            &mut app,
            crate::app::pr_clone::PrFolderCheck::Open,
            Ok((
                held,
                Some(dux_core::status_text::ReviewCopyOutlook::NotNeeded),
            )),
        );
        assert!(matches!(
            pr_form(&app).question_for("fix-docs-review"),
            crate::app::PrReviewQuestion::None
        ));
    }

    #[test]
    fn an_edit_while_the_press_is_being_checked_cancels_it_out_loud() {
        let start = tempdir().expect("start folder");
        let mut app = app_with_start_folder(start.path());
        open_pr_clone_form(
            &mut app,
            pr_offer(
                "fix-docs",
                dux_core::status_text::ReviewCopyOutlook::NotNeeded,
            ),
        );
        // The press goes out for its folder check, and the name is edited
        // before the answer lands.
        tap(&mut app, KeyCode::Enter);
        assert_eq!(
            pr_form(&app).check_purpose,
            crate::app::pr_clone::PrFolderCheck::Submit
        );
        tap(&mut app, KeyCode::Tab);
        type_text(&mut app, "x");
        assert_eq!(
            pr_form(&app).error.as_deref(),
            Some(
                "That changed while the folder was being checked, so nothing will be sent. \
                 Press Enter again."
            )
        );
        settle_pr_clone_check(&mut app);
        assert_eq!(
            app.status.text(),
            "The form changed while the folder was being checked, so nothing was sent. Press \
             Enter again."
        );
        assert_ne!(
            app.status.tone(),
            crate::statusline::StatusTone::Error,
            "the engine was never asked"
        );

        // An empty name is never sent, whatever the form said when the press
        // went out.
        let name_is_empty = |app: &mut App| {
            if let PromptState::CloneProject { agent_name, .. } = &mut app.prompt {
                agent_name.clear();
            }
        };
        name_is_empty(&mut app);
        apply_pr_answer(
            &mut app,
            crate::app::pr_clone::PrFolderCheck::Submit,
            Ok((crate::app::PrFolder::Free, None)),
        );
        assert_eq!(app.status.text(), "Type a name for the agent, or cancel.");
    }

    /// A folder check whose worker dies leaves no check out, so a later edit
    /// keeps the sentence that says the check stopped rather than claiming the
    /// form changed under a check that no longer exists.
    #[test]
    fn a_folder_check_that_dies_is_not_still_out_for_the_next_edit() {
        let start = tempdir().expect("start folder");
        let mut app = app_with_start_folder(start.path());
        open_pr_clone_form(
            &mut app,
            pr_offer(
                "fix-docs",
                dux_core::status_text::ReviewCopyOutlook::NotNeeded,
            ),
        );
        // The press went out for its check, and the worker owns the only sender.
        let (tx, rx) = std::sync::mpsc::channel::<crate::app::PrCloneFolderAnswer>();
        app.pr_clone_check_rx = Some(rx);
        pr_form_mut(&mut app).checking = true;
        pr_form_mut(&mut app).check_purpose = crate::app::pr_clone::PrFolderCheck::Submit;
        drop(tx);

        app.drain_pr_clone_folder_check();
        let stopped = pr_form(&app).error.as_deref().map(str::to_string);
        assert!(
            stopped
                .as_deref()
                .is_some_and(|sentence| sentence.contains("stopped unexpectedly")),
            "the line must say the check stopped, got {stopped:?}"
        );

        app.note_pr_clone_edit(crate::app::pr_clone::PrEdit::Name);

        assert_eq!(
            pr_form(&app).error.as_deref(),
            stopped.as_deref(),
            "no check is out, so the sentence about the stopped one stays"
        );
    }

    #[test]
    fn a_refused_pr_clone_destination_draws_the_path_as_a_chip() {
        use ratatui::Terminal;
        use ratatui::backend::TestBackend;

        let start = tempdir().expect("start folder");
        let mut app = app_with_start_folder(start.path());
        open_pr_clone_form(&mut app, pr_offer("fix-docs", needed_outlook()));
        if let PromptState::CloneProject { destination, .. } = &mut app.prompt {
            destination.set_text("widget".to_string());
        }
        app.note_pr_clone_edit(crate::app::pr_clone::PrEdit::Folder);
        app.spawn_pr_clone_folder_check(crate::app::pr_clone::PrFolderCheck::Submit);
        settle_pr_clone_check(&mut app);

        let mut terminal = Terminal::new(TestBackend::new(140, 50)).expect("terminal");
        terminal
            .draw(|frame| app.render(frame))
            .expect("render app");
        let buf = terminal.backend().buffer();
        let rows: Vec<String> = (0..50)
            .map(|y| (0..140).map(|x| buf[(x, y)].symbol()).collect())
            .collect();
        let joined = rows.join("\n");
        assert!(
            !joined.contains("\"widget\""),
            "the refusal must not quote the path:\n{joined}"
        );

        let theme = &app.theme;
        let needle: Vec<char> = " widget ".chars().collect();
        let len = u16::try_from(needle.len()).expect("needle fits");
        let mut found = false;
        for y in 0..50u16 {
            for x in 0..140u16.saturating_sub(len) {
                let matches_text = needle.iter().enumerate().all(|(i, c)| {
                    buf[(x + u16::try_from(i).expect("index fits"), y)].symbol() == c.to_string()
                });
                if matches_text
                    && (x..x + len).all(|cx| {
                        let cell = &buf[(cx, y)];
                        cell.fg == theme.overlay_bg && cell.bg == theme.text_fg
                    })
                {
                    found = true;
                }
            }
        }
        assert!(found, "the path must be drawn as a chip:\n{joined}");
    }

    #[test]
    fn editing_the_folder_puts_the_form_back_to_the_offer_at_once() {
        let start = tempdir().expect("start folder");
        let mut app = app_with_start_folder(start.path());
        open_pr_clone_form(&mut app, pr_offer("fix-docs", needed_outlook()));
        let held = checkout_of(&app);
        apply_pr_answer(
            &mut app,
            crate::app::pr_clone::PrFolderCheck::Open,
            Ok((
                held,
                Some(dux_core::status_text::ReviewCopyOutlook::NoFreeName {
                    reason: "busy".to_string(),
                    branch: "fix-docs".to_string(),
                    message: dux_core::prose::Prose::new()
                        .text("No name is free.")
                        .into_segments(),
                }),
            )),
        );
        app.toggle_pr_clone_review_copy();
        assert!(matches!(
            pr_form(&app).folder,
            crate::app::PrFolder::Checkout { .. }
        ));
        // A press is out for the old folder when the folder is edited.
        pr_form_mut(&mut app).check_purpose = crate::app::pr_clone::PrFolderCheck::Submit;
        tap(&mut app, KeyCode::BackTab);
        tap(&mut app, KeyCode::BackTab);
        assert_eq!(clone_prompt_fields(&app).3, CloneProjectFocus::Destination);
        type_text(&mut app, "-other");

        let form = pr_form(&app);
        assert_eq!(form.folder, crate::app::PrFolder::Free);
        assert!(!form.review_copy_agreed);
        assert!(
            matches!(
                form.question_for("fix-docs"),
                crate::app::PrReviewQuestion::Needed(_)
            ),
            "the offer's own question, not the old folder's refusal"
        );
        assert_eq!(
            form.error.as_deref(),
            Some("The folder changed, so nothing will be sent. Press Enter to check it again.")
        );
        // The next press checks the new folder instead of repeating the old
        // answer: it is the unticked box that stops it now.
        tap(&mut app, KeyCode::Enter);
        assert_eq!(
            app.status.text(),
            "This agent needs a separate review copy of the pull request. Tick Create a review \
             copy to go ahead, or cancel."
        );
    }

    #[test]
    fn a_folder_that_only_changes_the_review_copy_answer_says_so() {
        let start = tempdir().expect("start folder");
        let mut app = app_with_start_folder(start.path());
        open_pr_clone_form(
            &mut app,
            pr_offer(
                "fix-docs",
                dux_core::status_text::ReviewCopyOutlook::NotNeeded,
            ),
        );
        let held = checkout_of(&app);
        apply_pr_answer(
            &mut app,
            crate::app::pr_clone::PrFolderCheck::Open,
            Ok((
                held.clone(),
                Some(dux_core::status_text::ReviewCopyOutlook::NotNeeded),
            )),
        );
        // Still a checkout, but now the copy is needed.
        apply_pr_answer(
            &mut app,
            crate::app::pr_clone::PrFolderCheck::Submit,
            Ok((held, Some(needed_outlook()))),
        );
        let said = app.status.text();
        assert!(
            said.starts_with("The review copy answer for that folder changed."),
            "{said}"
        );
        assert!(
            !said.contains("instead of cloning"),
            "the folder is the same one: {said}"
        );
        assert!(said.contains("Tick Create a review copy"), "{said}");
    }

    #[test]
    fn focus_leaves_the_review_copy_box_when_the_box_goes_away() {
        let start = tempdir().expect("start folder");
        let mut app = app_with_start_folder(start.path());
        open_pr_clone_form(&mut app, pr_offer("fix-docs", needed_outlook()));
        tap(&mut app, KeyCode::Enter);
        assert_eq!(
            clone_prompt_fields(&app).3,
            CloneProjectFocus::ReviewCopyCheckbox
        );
        let held = checkout_of(&app);
        apply_pr_answer(
            &mut app,
            crate::app::pr_clone::PrFolderCheck::Open,
            Ok((
                held,
                Some(dux_core::status_text::ReviewCopyOutlook::NotNeeded),
            )),
        );
        assert_eq!(
            clone_prompt_fields(&app).3,
            CloneProjectFocus::ChooseExisting,
            "the next stop that is still there"
        );
    }

    #[test]
    fn a_relative_start_folder_gives_an_absolute_default_destination() {
        let relative = std::path::Path::new(".");
        let destination = super::super::sessions::clone_destination_for(
            relative,
            "https://example.com/acme/w.git",
            &dux_core::gh::GithubHosts::github_com_only(),
        );
        assert!(
            std::path::Path::new(&destination).is_absolute() && destination.ends_with("/w"),
            "{destination}"
        );
    }

    #[test]
    fn clone_form_escape_closes_with_nothing_dispatched() {
        let start = tempdir().expect("start folder");
        let mut app = app_with_start_folder(start.path());
        app.execute_command("clone-project").unwrap();
        type_text(
            &mut app,
            &format!("{}/no-such-remote", start.path().display()),
        );

        assert!(matches!(app.prompt, PromptState::CloneProject { .. }));

        tap(&mut app, KeyCode::Esc);

        assert!(matches!(app.prompt, PromptState::None));
        let destination = start
            .path()
            .canonicalize()
            .expect("canonical start folder")
            .join("no-such-remote");
        assert!(!app.engine.is_in_flight(&InFlightKey::Clone(destination)));
    }

    #[test]
    #[expect(
        clippy::too_many_lines,
        reason = "one scenario walked in order on one app, each step asserting on the state the previous step left"
    )]
    fn clone_form_click_lands_the_caret_in_each_field_and_toggles_the_checkbox() {
        let start = tempdir().expect("start folder");
        let mut app = app_with_start_folder(start.path());
        app.execute_command("clone-project").unwrap();
        if let PromptState::CloneProject {
            address,
            destination,
            agent_name,
            randomize_name,
            ..
        } = &mut app.prompt
        {
            // Far longer than the field, with the caret at its end.
            *address = TextInput::with_text(format!(
                "https://example.com/{}/address-text",
                "a".repeat(120)
            ));
            *destination = TextInput::with_text("/dest-text".to_string());
            *agent_name = TextInput::with_text("agent-text".to_string());
            *randomize_name = false;
        }
        let mut terminal = ratatui::Terminal::new(TestBackend::new(120, 40)).expect("terminal");
        terminal
            .draw(|frame| app.render(frame))
            .expect("render frame");
        let buf = terminal.backend().buffer().clone();
        let OverlayMouseLayout::CloneProject { checkbox, .. } = app.overlay_layout.active else {
            panic!("expected the clone form's layout");
        };
        // Where the renderer drew `text`: the cell of its first character.
        let drawn_at = |text: &str| -> (u16, u16) {
            let cells: Vec<String> = text.chars().map(String::from).collect();
            for y in 0..buf.area.height {
                for x in 0..buf
                    .area
                    .width
                    .saturating_sub(usize_to_u16_wrapping(cells.len()))
                {
                    if cells
                        .iter()
                        .enumerate()
                        .all(|(i, c)| buf[(x + usize_to_u16_wrapping(i), y)].symbol() == c)
                    {
                        return (x, y);
                    }
                }
            }
            panic!("{text:?} is not on screen");
        };

        // The long address is drawn scrolled to its end, with the caret in
        // the cell after it.
        let (x, y) = drawn_at("address-text");
        assert_eq!(
            buf[(x + 12, y)].bg,
            app.theme.input_cursor_bg,
            "the caret is not drawn after the address"
        );

        // A click on the fourth character drawn puts the caret before it.
        let address_len = 20 + 120 + "/address-text".len();
        for (text, want_focus, want_cursor) in [
            ("agent-text", CloneProjectFocus::AgentName, 3),
            ("/dest-text", CloneProjectFocus::Destination, 3),
            (
                "address-text",
                CloneProjectFocus::Address,
                address_len - "address-text".len() + 3,
            ),
        ] {
            let (x, y) = drawn_at(text);
            app.handle_mouse(mouse(MouseEventKind::Down(MouseButton::Left), x + 3, y));
            match &app.prompt {
                PromptState::CloneProject {
                    address,
                    destination,
                    agent_name,
                    focus,
                    ..
                } => {
                    let field = match want_focus {
                        CloneProjectFocus::Address => address,
                        CloneProjectFocus::Destination => destination,
                        _ => agent_name,
                    };
                    assert_eq!(*focus, want_focus);
                    assert_eq!(field.cursor, want_cursor);
                }
                other => panic!("expected the clone form, got {other:?}"),
            }
        }

        app.handle_mouse(mouse(
            MouseEventKind::Down(MouseButton::Left),
            checkbox.expect("the random-name box").rect.x,
            checkbox.expect("the random-name box").rect.y,
        ));
        match &app.prompt {
            PromptState::CloneProject {
                randomize_name,
                focus,
                ..
            } => {
                assert!(*randomize_name);
                assert_eq!(*focus, CloneProjectFocus::RandomizedNameCheckbox);
            }
            other => panic!("expected the clone form, got {other:?}"),
        }

        // In the pull request's form the address is read-only: it publishes no
        // field, so a click on it lands no caret and moves no focus.
        tap(&mut app, KeyCode::Esc);
        open_pr_clone_form(
            &mut app,
            pr_offer(
                "fix-docs",
                dux_core::status_text::ReviewCopyOutlook::NotNeeded,
            ),
        );
        terminal
            .draw(|frame| app.render(frame))
            .expect("render the pull request form");
        let buf = terminal.backend().buffer().clone();
        let OverlayMouseLayout::CloneProject {
            address, checkbox, ..
        } = app.overlay_layout.active
        else {
            panic!("expected the clone form's layout");
        };
        assert!(address.is_none() && checkbox.is_none());
        let chip_row = (0..buf.area.height)
            .find(|&y| {
                (0..buf.area.width).any(|x| buf[(x, y)].symbol() == "g")
                    && (0..buf.area.width)
                        .map(|x| buf[(x, y)].symbol().to_string())
                        .collect::<String>()
                        .contains("https://github.com/acme/widget.git")
            })
            .expect("the address is on screen");
        let before = clone_prompt_fields(&app);
        app.handle_mouse(mouse(MouseEventKind::Down(MouseButton::Left), 30, chip_row));
        assert_eq!(clone_prompt_fields(&app), before);

        // On the button to an existing project the footer says what Space does
        // there, as every other button's footer does.
        tap(&mut app, KeyCode::Tab);
        tap(&mut app, KeyCode::Tab);
        assert_eq!(
            clone_prompt_fields(&app).3,
            CloneProjectFocus::ChooseExisting
        );
        terminal
            .draw(|frame| app.render(frame))
            .expect("render with the button focused");
        let shown: String = terminal
            .backend()
            .buffer()
            .content()
            .iter()
            .map(ratatui::buffer::Cell::symbol)
            .collect();
        assert!(shown.contains("Space act on focus"), "{shown}");
    }
}
