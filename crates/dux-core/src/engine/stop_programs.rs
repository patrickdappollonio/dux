//! Answering the question a worktree kept for the programs in it puts: stop
//! exactly those programs and delete the worktree, or keep it.

use std::path::{Path, PathBuf};

use super::{Engine, EventReaction, Final, StatusUpdate, status_op};
use crate::folder_programs::{StopFailure, StopProgramsTarget};
use crate::status_text::StatusText;
use crate::worktree_manager::{BranchRemoval, RemovalAdmission, RemovalError, RemovalOutcome};

/// Why stopping the programs and deleting the worktree did not finish.
#[derive(Debug)]
pub(crate) enum StopAndRemoveFailure {
    /// The programs did not all stop, so nothing was deleted.
    Stop(StopFailure),
    /// They stopped, and the removal that followed did not finish.
    Removal(RemovalError),
}

impl Engine {
    /// Stop the programs `target` names and then delete its worktree, as the
    /// worktree manager does, with a keyed busy whose final says how it ended.
    ///
    /// # Errors
    ///
    /// Refuses, before anything is stopped, a question settled after it was
    /// asked, a project dux no longer has and a worktree the manager would
    /// refuse to remove.
    pub fn stop_programs_and_delete_worktree(
        &mut self,
        target: StopProgramsTarget,
    ) -> anyhow::Result<StatusUpdate> {
        let folder = PathBuf::from(&target.folder);
        let shown = crate::home_path::shorten_home(&folder);
        let asked = if target.maker_unknown {
            crate::worktree_manager::RemovalAsked::MakerUnknown
        } else if target.delete_branch {
            crate::worktree_manager::RemovalAsked::Duxs(BranchRemoval::Delete)
        } else {
            crate::worktree_manager::RemovalAsked::Duxs(BranchRemoval::Keep)
        };
        // Before the admission, which settles the question itself.
        self.refuse_settled(
            &target.asked,
            &target.project_id,
            &target.folder,
            &shown,
            "Nothing was stopped or deleted",
        )?;
        let ticket = match self.admit_manager_removal(&target.project_id, &folder, asked) {
            None => {
                return Err(refusal(crate::status_text![
                    "Nothing was stopped or deleted: the project that owned ",
                    n(shown),
                    " is no longer in dux."
                ]));
            }
            Some(RemovalAdmission::Refused(outcome)) => {
                let prose = crate::worktree_manager::outcome_refusal_prose(&shown, &outcome)
                    .unwrap_or_default();
                return Err(refusal(StatusText::from(prose)));
            }
            Some(RemovalAdmission::Admitted(ticket)) => ticket,
        };
        let grace = crate::config::stop_programs_grace(self.config.stop_programs_wait_seconds);
        let registry = self.process_registry.clone();
        let stopped_names: Vec<String> = target
            .programs
            .iter()
            .map(|program| program.command.clone())
            .collect();
        let failure_folder = target.folder.clone();
        let op = status_op(crate::folder_programs::stopping(&target))
            .on_success(move |outcome: &RemovalOutcome| {
                removed_final(&stopped_names, &shown, outcome)
            })
            .on_failure(move |failure: &StopAndRemoveFailure| {
                failed_final(&failure_folder, failure)
            });
        let ticket = ticket.ending_under(op.key());
        let reaction = self.spawn_status_op(op, move || {
            crate::folder_programs::stop_named(&target, grace, &registry)
                .map_err(StopAndRemoveFailure::Stop)?;
            ticket.run().map_err(StopAndRemoveFailure::Removal)
        });
        match reaction {
            EventReaction::Status(update) => Ok(update),
            _ => Err(anyhow::anyhow!(
                "dux could not start stopping the programs in the worktree"
            )),
        }
    }

    /// The person chose to keep the worktree that question `asked` is about:
    /// nothing is stopped or deleted, every surface closes the question, and a
    /// keyed busy ends on a final that says the worktree was kept, or that it
    /// is already gone.
    ///
    /// # Errors
    ///
    /// Refuses a question settled after it was asked, and settles nothing: a
    /// question asked since stays open.
    pub fn keep_worktree_with_programs(
        &mut self,
        asked: &crate::folder_programs::QuestionId,
        project_id: &str,
        folder: &str,
    ) -> anyhow::Result<StatusUpdate> {
        let shown = crate::home_path::shorten_home(Path::new(folder));
        self.refuse_settled(asked, project_id, folder, &shown, "Nothing was changed")?;
        self.settle_stop_programs(crate::folder_programs::Settled::Worktree(
            folder.to_string(),
        ));
        let kept_folder = folder.to_string();
        let gone_shown = shown.clone();
        let op = status_op(crate::status_text![
            "Keeping the worktree at ",
            n(shown),
            "\u{2026}"
        ])
        .on_success(move |(): &()| Final::info(crate::folder_programs::kept(&kept_folder)))
        .on_failure(move |(): &()| {
            Final::info(crate::status_text![
                "The worktree at ",
                n(gone_shown),
                " is already gone, so there was nothing to keep, and no program was stopped."
            ])
        });
        let folder = PathBuf::from(folder);
        match self.spawn_status_op(op, move || {
            let place = crate::folder_wait::place_now(&folder);
            if place.is_some_and(|place| place.is_gone()) {
                Err(())
            } else {
                Ok(())
            }
        }) {
            EventReaction::Status(update) => Ok(update),
            other => {
                crate::logger::warn(&format!("keeping a worktree answered {other:?}"));
                Err(anyhow::anyhow!("dux could not start keeping the worktree."))
            }
        }
    }

    /// Refuse an answer to question `asked` when a settle after it closed it,
    /// opening the sentence with `nothing_done`.
    fn refuse_settled(
        &self,
        asked: &crate::folder_programs::QuestionId,
        project_id: &str,
        folder: &str,
        shown: &str,
        nothing_done: &str,
    ) -> anyhow::Result<()> {
        if self
            .removal_coordination
            .settled_programs
            .standing(asked, project_id, folder)
            != crate::folder_programs::Standing::Settled
        {
            return Ok(());
        }
        let mut refused = crate::answer::Refused::status(crate::status_text![
            nothing_done,
            ": the question about the worktree at ",
            n(shown.to_string()),
            " was settled after it was asked, by an answer on another screen or by the \
             worktree or its project leaving dux. Open the worktree manager to see what is \
             there now."
        ]);
        refused.reason = crate::answer::Reason::Changed;
        refused.subject = Some(crate::answer::Subject::Worktree);
        Err(refused.into())
    }

    /// Tell every surface the questions `settled` names are settled, so none
    /// keeps asking them.
    pub(crate) fn settle_stop_programs(&self, settled: crate::folder_programs::Settled) {
        let settle = self.removal_coordination.settled_programs.record(settled);
        let _ = self
            .worker_tx
            .send(crate::worker::WorkerEvent::StopProgramsSettled(settle));
    }
}

fn refusal(text: StatusText) -> anyhow::Error {
    crate::answer::Refused::status(text).into()
}

/// The final once the programs stopped and the manager's removal answered.
fn removed_final(stopped: &[String], shown: &str, outcome: &RemovalOutcome) -> Final {
    let mut text = StatusText::new();
    text.push("Stopped ");
    let names: Vec<&str> = stopped.iter().map(String::as_str).collect();
    text.push_names(&names);
    text.push(". ");
    match outcome {
        RemovalOutcome::Removed { path, branch } => {
            let report = crate::worktree_manager::removal_report(
                &crate::home_path::shorten_home(path),
                branch.as_ref(),
            );
            text.push(report.message);
            if report.warning {
                Final::warning(text)
            } else {
                Final::info(text)
            }
        }
        RemovalOutcome::NotManaged
        | RemovalOutcome::Attached
        | RemovalOutcome::BeingRemoved
        | RemovalOutcome::MakerUnknown
        | RemovalOutcome::NotHere(_)
        | RemovalOutcome::Busy { .. } => {
            text.push(StatusText::from(
                crate::worktree_manager::outcome_refusal_prose(shown, outcome).unwrap_or_default(),
            ));
            Final::warning(text)
        }
    }
}

/// The final when the programs did not all stop, or the removal after them
/// did not finish.
fn failed_final(folder: &str, failure: &StopAndRemoveFailure) -> Final {
    match failure {
        // STICKY: the worktree the person asked to delete is still on disk,
        // and something there would not stop.
        StopAndRemoveFailure::Stop(stop) => {
            Final::warning(crate::folder_programs::stop_failed(folder, stop)).sticky()
        }
        // STICKY: a question to answer.
        StopAndRemoveFailure::Removal(RemovalError::Programs(question)) => {
            Final::warning((**question).clone()).sticky()
        }
        StopAndRemoveFailure::Removal(
            RemovalError::Mounted(prose) | RemovalError::InTheWay(prose),
        ) => Final::error(prose.clone()),
        StopAndRemoveFailure::Removal(RemovalError::LeftoverFolder(leftover)) => {
            Final::error(leftover.prose())
        }
        StopAndRemoveFailure::Removal(RemovalError::Failed(message)) => {
            crate::logger::warn(&format!("could not remove worktree {folder}: {message}"));
            Final::error(crate::status_text![
                "Could not remove the worktree at ",
                n(crate::home_path::shorten_home(Path::new(folder))),
                ". Check the repository and try again; dux's log has the details."
            ])
        }
    }
}
