//! Looking for another filesystem mounted at or inside a worktree before a
//! delete ends anything: git's removal deletes everything under the folder, so
//! a delete that will be refused for a mount must leave the agent running.
//!
//! The walk of the folders runs on a worker; the delete waits for its answer as
//! an operation of its own and carries on, or ends, when the answer arrives.

use std::path::{Path, PathBuf};

use crate::engine::status_op::HandlerStatusOp;
use crate::engine::{
    BeginDeleteSessionOutcome, BeginDeleteSessionView, DeleteAskedBy, Engine, EventReaction, Final,
    FolderOnDelete, WorktreeOnDelete,
};
use crate::model::AgentSession;
use crate::prose::Prose;
use crate::status_text::StatusText;
use crate::worker::WorkerEvent;

/// Whether the caller of a delete has looked for a mount in the worktree.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Mounts {
    /// Nobody has: the delete looks first.
    Unchecked,
    /// Somebody has, and found none.
    Checked,
}

/// The key a followed delete waits on between its look for a mount ending well
/// and the surface starting the delete's own operation, which takes it over.
pub(crate) fn delete_after_look_key(session_id: &str) -> String {
    format!("delete-after-look:{session_id}")
}

/// What a mount check was started for.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum MountCheckSubject {
    /// The delete of one agent, by session id.
    Agent(String),
    /// The delete of one project and every agent in it, by project id.
    Project(String),
}

/// A delete waiting for its mount check, with what it was asked to do.
pub(crate) struct PendingAgentDelete {
    op: HandlerStatusOp<Result<(), Prose>>,
    worktree: WorktreeOnDelete,
    branches: crate::branch_history::BranchDeleteRequest,
    folder_on_delete: FolderOnDelete,
    asked_by: DeleteAskedBy,
}

impl PendingAgentDelete {
    /// What the delete was asked to do with the agent's branches.
    pub(crate) fn branches(&self) -> &crate::branch_history::BranchDeleteRequest {
        &self.branches
    }
}

/// The refusal for `worktree` when another filesystem is mounted at or inside
/// it, or dux cannot tell whether one is. Blocking: walks the folders.
fn mount_refusal(worktree: &Path) -> Option<Prose> {
    crate::agent_folders::mount_inside(worktree)
        .err()
        .map(|kept| crate::git::WorktreeMounted::from_kept(worktree, &kept).prose())
}

/// What a check that settles into `refusal` ends on.
fn check_final(look: &Result<(), Prose>) -> Final {
    match look {
        Err(prose) => Final::error(StatusText::from(prose.clone())),
        Ok(()) => Final::clear(),
    }
}

impl Engine {
    /// Look for a mount in each of `worktrees` on a worker, which answers with a
    /// [`WorkerEvent::WorktreeMountsChecked`] for `subject`.
    ///
    /// # Errors
    ///
    /// Returns the sentence to show when the worker could not be started.
    pub(crate) fn spawn_mount_check(
        &self,
        subject: MountCheckSubject,
        worktrees: Vec<PathBuf>,
    ) -> Result<(), Prose> {
        let tx = self.worker_tx.clone();
        let stand_ins = crate::agent_folders::StandInsCarried::capture();
        super::spawn_worker::spawn_engine_thread("dux-mount-check", move || {
            stand_ins.install();
            let refusal = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                worktrees
                    .iter()
                    .find_map(|worktree| mount_refusal(worktree))
            }))
            .unwrap_or_else(|_| {
                Some(Prose::from(
                    "dux stopped unexpectedly while looking for another filesystem mounted in \
                     the worktree, so nothing was ended or removed. Try again.",
                ))
            });
            let _ = tx.send(WorkerEvent::WorktreeMountsChecked { subject, refusal });
        })
        .map(drop)
        .map_err(|err| {
            Prose::from(
                format!(
                    "dux could not start looking for another filesystem mounted in the \
                     worktree ({err}), so nothing was ended or removed. Try again."
                )
                .as_str(),
            )
        })
    }

    /// Whether the delete of `session_id` is still looking for a mount in its
    /// worktree, with nothing of the agent ended yet.
    #[must_use]
    pub fn delete_is_looking_for_a_mount(&self, session_id: &str) -> bool {
        self.removal_coordination
            .mount_checks
            .contains_key(session_id)
    }

    /// Start the delete's look for a mount in `worktree_path`: nothing of the
    /// agent is ended until it finds none.
    pub(crate) fn begin_mount_check_for_delete(
        &mut self,
        session: &AgentSession,
        worktree_path: &str,
        worktree: WorktreeOnDelete,
        branches: &crate::branch_history::BranchDeleteRequest,
        folder_on_delete: FolderOnDelete,
    ) -> BeginDeleteSessionOutcome {
        let op = crate::engine::status_op(crate::status_text![
            "Checking whether another filesystem is mounted in the worktree of agent ",
            q(session.display_label()),
            " before deleting it\u{2026}"
        ])
        .resolve_in_handler(check_final)
        .with_scope(self.current_origin.clone());
        if let Err(refusal) = self.spawn_mount_check(
            MountCheckSubject::Agent(session.id.clone()),
            vec![PathBuf::from(worktree_path)],
        ) {
            return BeginDeleteSessionOutcome::Refused {
                message: StatusText::from(refusal),
            };
        }
        let busy = self.begin_status_op(&op);
        // No new tab starts while the delete looks.
        self.closing_sessions.insert(session.id.clone());
        self.removal_coordination.mount_checks.insert(
            session.id.clone(),
            PendingAgentDelete {
                op,
                worktree,
                branches: branches.clone(),
                folder_on_delete,
                asked_by: DeleteAskedBy::OtherSurface,
            },
        );
        BeginDeleteSessionOutcome::Checking { busy }
    }

    /// The delete of `session_id` that is looking for a mount was asked for by
    /// the web layer, which carries it on when the look passes.
    pub(crate) fn note_look_asked_by_browser(&mut self, session_id: &str) {
        if let Some(pending) = self.removal_coordination.mount_checks.get_mut(session_id) {
            pending.asked_by = DeleteAskedBy::Browser;
        }
    }

    /// `WorkerEvent::WorktreeMountsChecked`: a delete's look for a mount ended.
    pub(crate) fn process_worktree_mounts_checked(
        &mut self,
        subject: &MountCheckSubject,
        refusal: Option<Prose>,
    ) -> EventReaction {
        match subject {
            MountCheckSubject::Agent(session_id) => {
                self.agent_mount_check_settled(session_id, refusal)
            }
            MountCheckSubject::Project(project_id) => {
                self.project_mount_check_settled(project_id, refusal)
            }
        }
    }

    fn agent_mount_check_settled(
        &mut self,
        session_id: &str,
        refusal: Option<Prose>,
    ) -> EventReaction {
        let Some(pending) = self.removal_coordination.mount_checks.remove(session_id) else {
            return EventReaction::Nothing;
        };
        self.closing_sessions.remove(session_id);
        let look_key = pending.op.id().to_string();
        let scope = pending.op.scope().clone();
        let look = refusal.map_or(Ok(()), Err);
        let settled = pending.op.resolve(&look).into_reaction();
        if look.is_err() {
            return settled;
        }
        // A client following the delete goes on following it past the look.
        self.operations
            .hand_off(&look_key, &delete_after_look_key(session_id));
        let outcome = self.begin_delete_session_after_mount_check(
            session_id,
            pending.worktree,
            &pending.branches,
            pending.folder_on_delete,
        );
        EventReaction::Multi(vec![
            settled,
            EventReaction::BeginDeleteSessionView(Box::new(BeginDeleteSessionView {
                session_id: session_id.to_string(),
                outcome,
                asked_by: pending.asked_by,
                scope,
            })),
        ])
    }

    /// The look for a mount of `session_id`'s project covered the agent's
    /// worktree and found none there either: settle the agent's own look as
    /// passed and answer the status reaction and the delete that carries on,
    /// so it ends with the project instead of outliving it.
    pub(crate) fn settle_agent_look_for_project(
        &mut self,
        session_id: &str,
    ) -> Option<(EventReaction, BeginDeleteSessionOutcome)> {
        let pending = self.removal_coordination.mount_checks.remove(session_id)?;
        self.closing_sessions.remove(session_id);
        let look_key = pending.op.id().to_string();
        let settled = pending.op.resolve(&Ok(())).into_reaction();
        // A client following the delete goes on following it past the look.
        self.operations
            .hand_off(&look_key, &delete_after_look_key(session_id));
        Some((
            settled,
            self.begin_delete_session_after_mount_check(
                session_id,
                pending.worktree,
                &pending.branches,
                pending.folder_on_delete,
            ),
        ))
    }
}
