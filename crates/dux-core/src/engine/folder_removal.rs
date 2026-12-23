//! Deleting the folder dux created for a standalone agent once its record is
//! gone and its processes have stopped, after the checks a worktree removal makes.

use std::collections::HashSet;
use std::path::{Path, PathBuf};

use crate::agent_folders::FolderKept;
use crate::engine::events::RemovalPlace;
use crate::engine::{Engine, Final};
use crate::model::DirectoryIdentity;
use crate::storage::PendingFolderRemoval;
use crate::worker::WorkerEvent;

/// One folder dux created, to delete once its agent's processes are gone.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CreatedFolderRemoval {
    /// The deleted agent, which is not an occupant of its own folder.
    pub session_id: String,
    pub path: PathBuf,
    /// The identity it had when dux created it.
    pub identity: DirectoryIdentity,
    /// The deleted agent's name, for the status.
    pub label: String,
}

impl CreatedFolderRemoval {
    fn row(&self) -> PendingFolderRemoval {
        PendingFolderRemoval {
            session_id: self.session_id.clone(),
            label: self.label.clone(),
            path: self.path.to_string_lossy().into_owned(),
            identity: self.identity,
        }
    }
}

/// A folder removal held from the start of its agent's delete until it runs.
#[derive(Debug)]
pub struct GroupFolderRemoval {
    /// The tabs and terminals of the deleted agent still terminating.
    pub pending_ids: HashSet<String>,
    /// The removal to run once they are all gone.
    pub removal: CreatedFolderRemoval,
    /// Whether the agent's record is gone and the removal written down in
    /// its place. Nothing is deleted before.
    pub record_gone: bool,
    /// The claim on the folder, taken when the delete began.
    claim: crate::worktree_ops::RemovalClaim,
}

impl Engine {
    pub(crate) fn session_pty_ids(&self, session_id: &str) -> HashSet<String> {
        let mut ids: HashSet<String> = self
            .tab_ids_for_session(session_id)
            .into_iter()
            .filter(|id| self.providers.contains_key(id.as_ref_id()))
            .map(|id| id.as_str().to_string())
            .collect();
        ids.extend(
            self.companion_terminals
                .iter()
                .filter(|(_, terminal)| terminal.owner.closed_by_session_delete(session_id))
                .map(|(id, _)| id.clone()),
        );
        ids.extend(
            self.terminating_ptys
                .iter()
                .filter(|entry| {
                    entry
                        .owner
                        .as_ref()
                        .is_some_and(|owner| owner.session_id == session_id)
                })
                .map(|entry| entry.id.clone()),
        );
        ids
    }

    /// Hold the removal of the folder of an agent whose delete has begun, claiming it
    /// now so nothing new can start; nothing is deleted until the record is gone.
    pub(crate) fn hold_created_folder_removal(
        &mut self,
        removal: CreatedFolderRemoval,
        pty_ids: HashSet<String>,
    ) {
        self.pending_folder_removals
            .retain(|group| group.removal.session_id != removal.session_id);
        let claim = self
            .removal_coordination
            .ops
            .announce_removal(&removal.path);
        self.pending_folder_removals.push(GroupFolderRemoval {
            pending_ids: pty_ids,
            removal,
            record_gone: false,
            claim,
        });
    }

    /// The row to write down with the deletion of `session_id`'s record, when
    /// a removal of its folder is held.
    pub(crate) fn held_folder_removal_row(&self, session_id: &str) -> Option<PendingFolderRemoval> {
        self.pending_folder_removals
            .iter()
            .find(|group| !group.record_gone && group.removal.session_id == session_id)
            .map(|group| group.removal.row())
    }

    /// Where the folder dux created for `session_id` is, and its mark, when
    /// the agent's delete keeps it.
    pub(crate) fn kept_created_folder(
        &self,
        session_id: &str,
    ) -> Option<(PathBuf, Option<crate::model::FolderMark>)> {
        if self.held_folder_removal_row(session_id).is_some() {
            return None;
        }
        let session = self.sessions.iter().find(|s| s.id == session_id)?;
        match session.workspace.folder_removal_right() {
            crate::model::FolderRemovalRight::CreatedByDux { path, identity } => {
                Some((PathBuf::from(path), identity.mark))
            }
            crate::model::FolderRemovalRight::ChosenByUser { .. }
            | crate::model::FolderRemovalRight::ExternalWorktree { .. }
            | crate::model::FolderRemovalRight::NotAFolder => None,
        }
    }

    /// Drop finished removal workers and keep `spawned` when it started; an
    /// error comes back for the caller to undo what it promised and report.
    pub(crate) fn track_removal_worker(
        &mut self,
        spawned: std::io::Result<std::thread::JoinHandle<()>>,
    ) -> std::io::Result<()> {
        self.removal_workers.retain(|worker| !worker.is_finished());
        match spawned {
            Ok(handle) => {
                self.removal_workers.push(handle);
                Ok(())
            }
            Err(err) => Err(err),
        }
    }

    /// Let go of a folder dux created and keeps, on a worker.
    pub(crate) fn let_go_of_created_folder(
        &mut self,
        path: PathBuf,
        mark: Option<crate::model::FolderMark>,
    ) {
        let spawned = super::spawn_worker::spawn_engine_thread("dux-folder-let-go", move || {
            crate::agent_folders::let_go(&path, mark);
        });
        if let Err(err) = self.track_removal_worker(spawned) {
            crate::logger::warn(&format!(
                "could not start the work that removes a kept folder's marker file: {err}"
            ));
        }
    }

    pub(crate) fn settle_held_folder_removal(&mut self, session_id: &str, record: RecordFate) {
        if record == RecordFate::Kept {
            self.pending_folder_removals
                .retain(|group| group.record_gone || group.removal.session_id != session_id);
            return;
        }
        let terminating: HashSet<&str> = self
            .terminating_ptys
            .iter()
            .map(|entry| entry.id.as_str())
            .collect();
        for group in &mut self.pending_folder_removals {
            if group.removal.session_id == session_id {
                group.record_gone = true;
                group
                    .pending_ids
                    .retain(|id| terminating.contains(id.as_str()));
            }
        }
        self.release_folder_removals(&[]);
    }

    pub(crate) fn folder_removals_waiting(&self) -> usize {
        self.pending_folder_removals
            .iter()
            .filter(|group| group.record_gone)
            .count()
    }

    pub(crate) fn release_folder_removals(&mut self, reaped_ids: &[String]) {
        if self.pending_folder_removals.is_empty() {
            return;
        }
        for group in &mut self.pending_folder_removals {
            for id in reaped_ids {
                group.pending_ids.remove(id);
            }
        }
        let (ready, waiting): (Vec<_>, Vec<_>) = std::mem::take(&mut self.pending_folder_removals)
            .into_iter()
            .partition(|group| group.record_gone && group.pending_ids.is_empty());
        self.pending_folder_removals = waiting;
        for group in ready {
            self.dispatch_created_folder_removal(group.removal, group.claim, Resumed::No);
        }
    }

    pub(crate) fn resume_pending_folder_removals(&mut self) {
        self.resume_pending_folder_removals_in(|_| true);
    }

    /// [`Self::resume_pending_folder_removals`] for the folders `wanted` takes,
    /// leaving those dux still waits to hear from.
    pub(crate) fn resume_pending_folder_removals_in(&mut self, wanted: impl Fn(&str) -> bool) {
        let rows = match self.session_store.load_pending_folder_removals() {
            Ok(rows) => rows,
            Err(err) => {
                crate::logger::error(&format!(
                    "could not read the folder deletions left from the last run: {err:#}"
                ));
                return;
            }
        };
        let rows: Vec<_> = rows
            .into_iter()
            .filter(|row| wanted(&row.path) && !self.removal_waits_for_its_folder(&row.path))
            .collect();
        for row in rows {
            // Written in the transaction that deleted the record, so an agent
            // with this id is a different one, and its folder is not this
            // removal's to take.
            if self.sessions.iter().any(|s| s.id == row.session_id) {
                self.forget_pending_folder_removal(&row.session_id);
                continue;
            }
            let removal = CreatedFolderRemoval {
                session_id: row.session_id,
                path: PathBuf::from(row.path),
                identity: row.identity,
                label: row.label,
            };
            let claim = self
                .removal_coordination
                .ops
                .announce_removal(&removal.path);
            self.dispatch_created_folder_removal(removal, claim, Resumed::Yes);
        }
    }

    fn forget_pending_folder_removal(&self, session_id: &str) {
        if let Err(err) = self
            .session_store
            .delete_pending_folder_removal(session_id, crate::storage::CreatedFolderFate::Kept)
        {
            crate::logger::warn(&format!(
                "could not clear the folder deletion of agent {session_id}: {err:#}"
            ));
        }
    }

    /// Delete the folder on a worker, with a busy status and a final. A folder with
    /// anything in it, or no longer dux's, is kept with a warning and its mark let go; no retry.
    fn dispatch_created_folder_removal(
        &mut self,
        removal: CreatedFolderRemoval,
        claim: crate::worktree_ops::RemovalClaim,
        resumed: Resumed,
    ) {
        let op = folder_removal_op(&removal, resumed);
        let pending = self.begin_status_op(&op);
        let _ = self.worker_tx.send(WorkerEvent::PollerStatus(pending));
        // The PTYs dux runs and the creates under way are known only here.
        let occupant = self
            .folder_occupant(
                &removal.path,
                Some(&removal.session_id),
                crate::engine::StoppingProcesses::Occupy,
            )
            .map(|occupant| occupant.created_folder_kept(&removal.path));
        let key = op.status_key().to_string();
        let tx = self.worker_tx.clone();
        let inputs = FolderRemovalInputs {
            claim,
            wait: self.removal_wait(),
            registry: self.process_registry.clone(),
            db_path: self.paths.sessions_db_path.clone(),
        };
        let CreatedFolderRemoval {
            session_id,
            path,
            identity,
            label,
        } = removal;
        let (unstarted, unstarted_path) = (session_id.clone(), path.clone());
        let unstarted_label = label.clone();
        // A removal that joined another leaves the mark to that one.
        let unstarted_mark = (!matches!(inputs.claim, crate::worktree_ops::RemovalClaim::Join(_)))
            .then_some(identity.mark);
        let spawned = super::spawn_worker::spawn_engine_thread("dux-folder-remove", move || {
            let late_key = op.status_key().to_string();
            let result = folder_removal_unless_silent(&path, tx.clone(), late_key, &label, {
                let path = path.clone();
                move || {
                    let db_path = inputs.db_path.clone();
                    let joined = matches!(inputs.claim, crate::worktree_ops::RemovalClaim::Join(_));
                    let result = match occupant {
                        Some(kept) => Err(kept),
                        None => {
                            perform_created_folder_removal(&session_id, &path, identity, inputs)
                        }
                    };
                    if result.is_err() && !joined {
                        let mark = identity.mark;
                        if crate::folder_wait::place_now(&path).is_some() {
                            crate::agent_folders::let_go(&path, mark);
                        } else {
                            // Waits for the drive on a thread nothing else needs.
                            let path = path.clone();
                            std::thread::spawn(move || crate::agent_folders::let_go(&path, mark));
                        }
                    }
                    forget_pending_folder_removal_in(&db_path, &session_id, folder_fate(&result));
                    result
                }
            });
            let _ = tx.send(WorkerEvent::StatusOpCompleted {
                resolved: op.resolve(&result),
            });
        });
        if let Err(err) = self.track_removal_worker(spawned) {
            crate::logger::error(&format!("could not start the folder removal: {err}"));
            self.forget_pending_folder_removal(&unstarted);
            if let Some(mark) = unstarted_mark {
                self.let_go_of_created_folder(unstarted_path.clone(), mark);
            }
            let _ = self.worker_tx.send(WorkerEvent::StatusOpCompleted {
                resolved: crate::engine::ResolvedFinal::new(
                    key,
                    kept_final(
                        &unstarted_label,
                        &unstarted_path,
                        &FolderKept::untouched(format!(
                            "dux could not start the background work that deletes it ({err})"
                        )),
                    ),
                ),
            });
        }
    }
}

/// What became of an agent's record when its deletion ended.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum RecordFate {
    Gone,
    Kept,
}

/// Whether a removal is finished at a start, after an earlier run of dux
/// quit before finishing it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Resumed {
    No,
    Yes,
}

/// The status op of one folder removal: its busy, and its final for each
/// outcome.
fn folder_removal_op(
    removal: &CreatedFolderRemoval,
    resumed: Resumed,
) -> crate::engine::StatusOp<crate::agent_folders::RemovedFolder, FolderKept> {
    let shown = crate::home_path::shorten_home(&removal.path);
    let label = removal.label.clone();
    let (success_label, success_path) = (label.clone(), shown.clone());
    let (failure_label, failure_path) = (label.clone(), removal.path.clone());
    let since = match resumed {
        Resumed::No => "",
        Resumed::Yes => ", which dux had not finished when it last quit",
    };
    crate::engine::status_op(crate::status_text![
        "Deleting the folder ",
        q(shown),
        " that dux created for deleted agent ",
        q(label),
        format!("{since}\u{2026}")
    ])
    .on_success(
        move |outcome: &crate::agent_folders::RemovedFolder| match outcome {
            crate::agent_folders::RemovedFolder::Removed => Final::info(crate::status_text![
                "Deleted the folder ",
                q(success_path.clone()),
                " that dux created for agent ",
                q(success_label.clone()),
                format!(", with everything in it{since}.")
            ]),
            crate::agent_folders::RemovedFolder::AlreadyGone => Final::info(crate::status_text![
                "Nothing is at the path of the folder ",
                q(success_path.clone()),
                " that dux created for deleted agent ",
                q(success_label.clone()),
                ", so nothing was deleted. A folder that was moved is still wherever it was \
                 moved to."
            ]),
        },
    )
    .on_failure(move |kept: &FolderKept| kept_final(&failure_label, &failure_path, kept))
}

/// The final for a folder that was kept, in whole or in part, saying why.
fn kept_final(label: &str, path: &Path, kept: &FolderKept) -> Final {
    // STICKY: a folder the user asked to delete is still on disk, and only
    // they can deal with it.
    Final::warning(kept_message(label, path, kept)).sticky()
}

fn kept_message(label: &str, path: &Path, kept: &FolderKept) -> crate::status_text::StatusText {
    use crate::agent_folders::KeptNext;
    let opening = match (kept.next, kept.deleted_some) {
        (KeptNext::WaitForItsDrive, _) => "Stopped deleting the folder ",
        (_, true) => "Deleted only part of the folder ",
        (_, false) => "Kept the folder ",
    };
    let closing = match (kept.next, kept.deleted_some) {
        (KeptNext::DeleteYourself, false) => ". Delete it yourself if you no longer need it.",
        (KeptNext::DeleteYourself, true) => ". Delete the rest yourself if you no longer need it.",
        (KeptNext::LeaveItForAnotherAgent, _) => {
            ". It stays for that agent, so there is nothing for you to do."
        }
        (KeptNext::ReconnectThenDeleteYourself, _) => {
            ". Check that the drive or network share it is on is connected, then delete it \
             yourself if you no longer need it."
        }
        (KeptNext::CheckTheSilentFolder, _) => {
            ". Check that the drive or network share that folder is on is connected; once it \
             answers, make sure it does not lead into this folder before you delete this \
             folder yourself."
        }
        (KeptNext::WaitForItsDrive, _) => {
            ". Check that the drive or network share it is on is connected; dux says here how \
             the deletion ended once the folder answers."
        }
    };
    crate::status_text![
        opening,
        n(crate::home_path::shorten_home(path)),
        " that dux created for deleted agent ",
        n(label.to_string()),
        ": ",
        kept.reason.clone(),
        closing
    ]
}

/// What the folder removal's worker takes from the engine.
struct FolderRemovalInputs {
    /// The claim taken when the delete began.
    claim: crate::worktree_ops::RemovalClaim,
    /// How long to wait for operations holding the folder.
    wait: std::time::Duration,
    /// Every session dux follows, the deleted agent's included.
    registry: crate::process_sessions::AgentProcessRegistry,
    /// The session database, for the last look over agents and projects.
    db_path: PathBuf,
}

/// What `work`, the deletion of `path`, answers, or that the folder went silent
/// meanwhile: it then goes on once the folder answers, and says how it ended
/// through `tx`, under `key`, so that replaces the deletion's final.
fn folder_removal_unless_silent(
    path: &Path,
    tx: std::sync::mpsc::Sender<WorkerEvent>,
    key: String,
    label: &str,
    work: impl FnOnce() -> Result<crate::agent_folders::RemovedFolder, FolderKept> + Send + 'static,
) -> Result<crate::agent_folders::RemovedFolder, FolderKept> {
    let (late_label, late_path) = (label.to_string(), path.to_path_buf());
    crate::folder_wait::unless_silent(&[path.to_path_buf()], work, move |result| {
        let status = match result {
            Err(crate::folder_wait::Panicked) => {
                crate::engine::StatusUpdate::warning(crate::folder_wait::panicked_after_giving_up(
                    crate::folder_wait::Doing::Deleting,
                    &late_path,
                ))
            }
            Ok(Ok(_)) => crate::engine::StatusUpdate::info(
                crate::prose::Prose::new()
                    .text("Deleted the folder ")
                    .name(crate::home_path::shorten_home(&late_path))
                    .text(" that dux created for agent ")
                    .name(late_label)
                    .text(": it answers again."),
            ),
            Ok(Err(kept)) => {
                crate::engine::StatusUpdate::warning(kept_message(&late_label, &late_path, &kept))
            }
        };
        crate::folder_wait::say_how_it_ended(&tx, Some(key), status);
    })
    .unwrap_or_else(|why| {
        Err(match why {
            crate::folder_wait::NoAnswer::Silent(_) => FolderKept::untouched_then(
                "it stopped answering while dux was deleting it, so part of it may already be gone",
                crate::agent_folders::KeptNext::WaitForItsDrive,
            ),
            crate::folder_wait::NoAnswer::NotStarted(err) => FolderKept::untouched(format!(
                "dux could not start deleting it because the system refused it a thread ({err}), \
                 so nothing was deleted"
            )),
        })
    })
}

/// The removal, on a worker thread. Nothing is ended, and the claim is
/// finished on every exit; a panic becomes an `Err`.
fn perform_created_folder_removal(
    session_id: &str,
    folder: &Path,
    identity: DirectoryIdentity,
    inputs: FolderRemovalInputs,
) -> Result<crate::agent_folders::RemovedFolder, FolderKept> {
    use std::panic::AssertUnwindSafe;
    let FolderRemovalInputs {
        claim,
        wait,
        registry,
        db_path,
    } = inputs;
    let folder_text = folder.to_string_lossy().into_owned();
    let nothing_ended = crate::engine::RemovalProcesses::none();
    let mut lease = None;
    let result = std::panic::catch_unwind(AssertUnwindSafe(|| {
        let leading = match claim {
            crate::worktree_ops::RemovalClaim::Lead(leading) => lease.insert(leading),
            crate::worktree_ops::RemovalClaim::Join(_) => {
                return Err(FolderKept::untouched("dux is already deleting it"));
            }
        };
        let _ = super::events::look_again_at_folders(&[&registry], &[]);
        if let Some(reason) = super::events::standalone_processes_keep_in(
            &registry,
            &folder_text,
            RemovalPlace::CreatedFolder,
        ) {
            return Err(crate::status_text::StatusText::from(reason).into());
        }
        if let Some(reason) = super::events::cwd_keeps_in(
            &registry,
            &folder_text,
            &nothing_ended,
            RemovalPlace::CreatedFolder,
        ) {
            return Err(crate::status_text::StatusText::from(reason).into());
        }
        let leading: &crate::worktree_ops::RemovalLease = leading;
        let next = std::cell::Cell::new(crate::agent_folders::KeptNext::DeleteYourself);
        super::events::wait_then_last_look_in(
            leading,
            &folder_text,
            wait,
            |_| {},
            &[&registry],
            RemovalPlace::CreatedFolder,
            || {
                created_folder_stored_occupant(leading, &db_path, session_id, &next)
                    .or_else(|| {
                        super::events::occupant_after_wait(
                            leading,
                            &registry,
                            &registry,
                            &nothing_ended,
                            None,
                        )
                    })
                    .or_else(|| worktree_inside_created_folder(folder))
                    .or_else(|| {
                        program_working_in(folder).map(|reason| {
                            super::events::KeptReason::NeedsInstruction(crate::prose::Prose::from(
                                reason.as_str(),
                            ))
                        })
                    })
            },
        )
        .map_err(|reason| FolderKept::untouched_then(reason.into_prose(), next.get()))?;
        crate::agent_folders::remove_created_folder(folder, identity)
    }))
    .unwrap_or_else(|payload| {
        let reason = crate::engine::spawn_worker::format_panic_payload(&*payload);
        crate::logger::error(&format!(
            "the folder removal of deleted agent {session_id} panicked: {reason}"
        ));
        Err(FolderKept::untouched(format!(
            "the work that deletes it stopped unexpectedly ({reason})"
        )))
    });
    if let Some(lease) = lease {
        lease.finish(
            result
                .clone()
                .map(|_| crate::engine::RemovedBranches::Outcomes(Vec::new()))
                .map_err(|kept| kept.reason),
        );
    }
    result
}

/// Why a folder dux created for a standalone agent stays: a git worktree is
/// inside it, of any repository, or dux cannot tell whether one is. Blocking.
pub(crate) fn worktree_inside_created_folder(folder: &Path) -> Option<super::events::KeptReason> {
    use crate::leftover_folders::WorktreeInside;
    let inside = crate::leftover_folders::worktree_inside(
        folder,
        None,
        crate::leftover_folders::OwnGitFile::IsInside,
    )?;
    let said = inside.prose();
    Some(super::events::KeptReason::AlreadyInstructs(match inside {
        WorktreeInside::Listed(_) | WorktreeInside::Marked(_) => said
            .text("; move that worktree out with ")
            .name("git worktree move")
            .text(" or remove it with ")
            .name("git worktree remove")
            .text(", then delete the folder yourself if you no longer want it"),
        WorktreeInside::Undecided { .. } => said.text(", so it stays"),
    }))
}

/// The agent or project the database now has in the folder the lease removes, besides
/// `session_id`, as the reason a created folder stays (an unreadable database keeps it too); sets
/// `next` to what the person can do about it.
fn created_folder_stored_occupant(
    lease: &crate::worktree_ops::RemovalLease,
    db_path: &Path,
    session_id: &str,
    next: &std::cell::Cell<crate::agent_folders::KeptNext>,
) -> Option<super::events::KeptReason> {
    match super::pending_removals::stored_occupant(
        db_path,
        lease.ops(),
        lease.path(),
        Some(session_id),
    ) {
        Ok(found) => found.map(|occupant| {
            next.set(occupant.created_folder_next());
            super::events::KeptReason::AlreadyInstructs(
                occupant.created_folder_reason(lease.path()),
            )
        }),
        Err(message) => Some(super::events::KeptReason::NeedsInstruction(
            crate::prose::Prose::from(message.as_str()),
        )),
    }
}

/// The reason to keep `folder`: any program of this user, dux-started or not,
/// whose current folder is `folder` or inside it. An unreadable list keeps it too.
pub fn program_working_in(folder: &Path) -> Option<String> {
    let table = match crate::process_sessions::read_process_table_strict() {
        Ok(table) => table,
        Err(why) => {
            return Some(format!(
                "dux could not read the process list to check that no program is working in it \
                 ({why})"
            ));
        }
    };
    match crate::process_sessions::occupants_of(&table, &[folder.to_path_buf()]) {
        Ok(found) => found.first().map(|who| {
            format!(
                "{} (pid {}) is working in it; close it or make it leave that folder first",
                who.command, who.pid
            )
        }),
        Err(why) => Some(format!(
            "dux could not check which programs are working in it ({why})"
        )),
    }
}

/// What became of the folder, as a removal's result says.
fn folder_fate(
    result: &Result<crate::agent_folders::RemovedFolder, FolderKept>,
) -> crate::storage::CreatedFolderFate {
    use crate::storage::CreatedFolderFate;
    match result {
        Ok(crate::agent_folders::RemovedFolder::Removed) => CreatedFolderFate::Removed,
        Ok(crate::agent_folders::RemovedFolder::AlreadyGone) => CreatedFolderFate::Missing,
        Err(kept) if kept.deleted_some => CreatedFolderFate::PartlyRemoved,
        Err(_) => CreatedFolderFate::Kept,
    }
}

/// Forget a written-down folder removal on a connection of its own. A failure is
/// logged; the next start then runs the removal again, finding the folder gone or kept.
fn forget_pending_folder_removal_in(
    db_path: &Path,
    session_id: &str,
    fate: crate::storage::CreatedFolderFate,
) {
    let cleared = crate::storage::SessionStore::open_live(db_path)
        .and_then(|store| store.delete_pending_folder_removal(session_id, fate));
    if let Err(err) = cleared {
        crate::logger::warn(&format!(
            "could not clear the finished folder deletion of agent {session_id}: {err:#}"
        ));
    }
}

use crate::engine::status_op::PendingStatusOp as _;
