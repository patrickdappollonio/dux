//! Worktree removals that must survive dux quitting in the middle of them.
//!
//! A delete with "delete the worktree" removes the agent's record at once and
//! the worktree only after the agent's processes are gone, which takes up to
//! the close grace. The request is written to SQLite when the delete is
//! accepted and cleared when the removal has run; a quit, a crash or a forced
//! exit inside that window is then finished by the next start, in a background
//! worker, with a status saying so. A clean quit finishes it inside the
//! shutdown wait instead.

use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

use crate::engine::events::{RemovedBranches, StatusUpdate, perform_deferred_removal_in};
use crate::engine::{DeferredWorktreeRemoval, Engine, RemovalProcesses};
use crate::status_text::StatusText;
use crate::storage::{PendingWorktreeRemoval, WorktreeLook};
use crate::worker::WorkerEvent;

/// How long a quit waits for git to remove a worktree once the agent's
/// processes are gone; a git that hangs on a lock is finished by the next start.
const QUIT_GIT_WAIT: Duration = Duration::from_secs(30);

/// What a quit says while it finishes the worktree removals of deleted agents.
/// Each surface prints [`Self::text`] on its own channel and treats
/// [`Self::is_warning`] as the one that leaves work for the next start.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RemovalsNote {
    /// The wait begins: the removals it waits for, and how to cut it short.
    Waiting(String),
    /// Every removal finished.
    Finished(String),
    /// The wait ended with removals left for the next start.
    Unfinished(String),
}

impl RemovalsNote {
    /// The sentence, the same in the log and on every surface.
    pub fn text(&self) -> &str {
        match self {
            Self::Waiting(text) | Self::Finished(text) | Self::Unfinished(text) => text,
        }
    }

    /// Whether the quit leaves removals undone.
    pub fn is_warning(&self) -> bool {
        match self {
            Self::Unfinished(_) => true,
            Self::Waiting(_) | Self::Finished(_) => false,
        }
    }

    fn waiting(count: usize) -> Self {
        Self::Waiting(format!(
            "Finishing {} of deleted agents before quitting; a second interrupt quits now \
             and leaves them for the next start.",
            removals_of(count)
        ))
    }

    fn finished() -> Self {
        Self::Finished("Finished every worktree removal before quitting.".to_string())
    }

    fn unfinished(count: usize) -> Self {
        Self::Unfinished(format!(
            "Quitting with {} unfinished; dux finishes them the next time it starts.",
            removals_of(count)
        ))
    }
}

fn removals_of(count: usize) -> String {
    crate::text::count_of_with(count, "worktree removal", "worktree removals")
}

/// The longest a quit takes to wind down at a `grace` of the children and of a
/// delete's own processes: the children's grace and the settle after killing what
/// is left, the wait for the processes of deleted agents on top of that, and
/// then git's removal of the worktrees. A caller that waits for a quit bounds the
/// wait by this and not by a number of its own.
pub fn quit_wind_down_bound(grace: Duration) -> Duration {
    let processes = grace + crate::process_sessions::KILL_SETTLE;
    processes * 3 + QUIT_GIT_WAIT
}

impl Engine {
    /// The projects as `(name, path)` pairs, the shape the removal and checkout
    /// guards ask their occupancy questions in.
    fn project_name_paths(&self) -> Vec<(String, String)> {
        self.projects
            .iter()
            .map(|project| (project.name.clone(), project.path.clone()))
            .collect()
    }

    /// What occupies `folder` or anything inside it, or `None` when it is free:
    /// the one occupancy question every removal path asks, so none can disagree.
    pub(crate) fn folder_occupant(
        &self,
        folder: &std::path::Path,
        removing: Option<&str>,
        stopping: StoppingProcesses,
    ) -> Option<Occupant> {
        let projects: Vec<(String, String)> = self.project_name_paths();
        occupant_in(
            folder,
            removing,
            stopping,
            &OccupancyFacts {
                agents: &self.sessions,
                projects: &projects,
                ops: &self.removal_coordination.ops,
                ptys: self.pty_occupants(),
                silent: self.folders_silent_now(),
            },
        )
    }

    /// The folders of agents and projects known to be silent now; asks none of them.
    fn folders_silent_now(&self) -> Vec<std::path::PathBuf> {
        self.sessions
            .iter()
            .map(crate::model::AgentSession::directory)
            .chain(self.projects.iter().map(|project| project.path.as_str()))
            .map(std::path::Path::new)
            .filter(|dir| crate::folder_wait::silent_folder_holding(dir).is_some())
            .map(std::path::Path::to_path_buf)
            .collect()
    }

    pub(crate) fn worktree_occupied_message(
        &self,
        session_id: &str,
        worktree_path: &str,
    ) -> Option<StatusText> {
        let folder = std::path::Path::new(worktree_path);
        let occupant = self.folder_occupant(folder, Some(session_id), StoppingProcesses::Ended)?;
        Some(occupant.kept_message(&crate::home_path::shorten_home(folder)))
    }

    /// Writes the removal down until it has run. A failure to write is logged
    /// and the removal goes ahead, since only a crash would then lose it.
    pub(crate) fn record_pending_removal(&self, label: &str, removal: &DeferredWorktreeRemoval) {
        // Everything the live dispatch would end, so a removal finished at the
        // next start ends exactly the same set of sessions.
        let mut sessions = removal.processes.sessions.clone();
        sessions
            .extend(self.process_sessions_in(std::path::Path::new(&removal.managed.worktree_path)));
        sessions.sort_by_key(|session| session.sid);
        sessions.dedup();
        let mut known = removal
            .processes
            .snapshot
            .get()
            .cloned()
            .unwrap_or_default();
        known.extend(self.process_registry.survivors_of(&sessions));
        known.sort_by_key(|identity| (identity.pid, identity.start_time));
        known.dedup();
        let row = PendingWorktreeRemoval {
            session_id: removal.session_id.clone(),
            label: label.to_string(),
            project_path: removal.project_path.clone(),
            managed: removal.managed.clone(),
            branches: removal.branches.clone(),
            process_sessions: sessions,
            process_snapshot: known,
            // Filled in below, and kept current from then on, by the registry's
            // one write path.
            process_registry: crate::process_sessions::RegistrySnapshot::default(),
        };
        let reason = if self.project_is_being_deleted(&removal.managed.project_id) {
            crate::storage::WorktreeStateReason::ProjectDelete
        } else {
            crate::storage::WorktreeStateReason::AgentDelete
        };
        if let Err(err) = self
            .session_store
            .insert_pending_worktree_removal_for(&row, reason)
        {
            crate::logger::error(&format!(
                "could not record the worktree removal of agent {} to finish after a quit: {err:#}",
                removal.session_id
            ));
        }
        self.process_registry.watch_pending(
            &removal.session_id,
            std::path::Path::new(&removal.managed.worktree_path),
            &self.paths.sessions_db_path,
        );
    }

    /// Clear the row of a pending removal that never ran on the engine's own
    /// connection; its worktree's record says it is still there.
    pub(crate) fn forget_pending_removal(&self, session_id: &str) {
        self.process_registry.unwatch_pending(session_id);
        if let Err(err) = self
            .session_store
            .delete_pending_worktree_removal_settled(session_id, Some(WorktreeLook::There))
        {
            crate::logger::warn(&format!(
                "could not clear the worktree removal of agent {session_id}: {err:#}"
            ));
        }
    }

    /// Clear the row of a pending removal git may have run for before dux stopped,
    /// leaving its worktree's record to be settled by a look on a thread of its own.
    fn forget_interrupted_removal(&self, row: &PendingWorktreeRemoval) {
        self.process_registry.unwatch_pending(&row.session_id);
        let mark = match self
            .session_store
            .delete_pending_worktree_removal_settled(&row.session_id, None)
        {
            Ok(mark) => mark,
            Err(err) => {
                crate::logger::warn(&format!(
                    "could not clear the worktree removal of agent {}: {err:#}",
                    row.session_id
                ));
                return;
            }
        };
        crate::agent_job::settle_removal_record_later(
            self.paths.sessions_db_path.clone(),
            row.managed.worktree_path.clone().into(),
            mark,
        );
    }

    /// Finishes every worktree removal a delete has started, bounded: a second
    /// interrupt stops the wait and leaves the rest for the next start. The wait
    /// is said through `on_note` when it begins and when it ends, and `on_wait`
    /// gets a turn on every pass of it, on this thread.
    pub fn finish_pending_worktree_removals(
        &mut self,
        abort: Option<&AtomicBool>,
        mut on_wait: impl FnMut(),
        mut on_note: impl FnMut(&RemovalsNote),
    ) {
        let aborted = || abort.is_some_and(|flag| flag.load(Ordering::SeqCst));
        if self.pending_group_removals.is_empty()
            && self.folder_removals_waiting() == 0
            && self
                .removal_workers
                .iter()
                .all(std::thread::JoinHandle::is_finished)
        {
            return;
        }
        let waiting = self.pending_group_removals.len()
            + self.folder_removals_waiting()
            + self
                .removal_workers
                .iter()
                .filter(|w| !w.is_finished())
                .count();
        let mut say = |note: RemovalsNote| {
            if note.is_warning() {
                crate::logger::warn(note.text());
            } else {
                crate::logger::info(note.text());
            }
            on_note(&note);
        };
        say(RemovalsNote::waiting(waiting));
        let barrier_deadline = self
            .terminating_ptys
            .iter()
            .map(|entry| entry.deadline)
            .max()
            .unwrap_or_else(Instant::now)
            + crate::process_sessions::KILL_SETTLE;
        loop {
            for removal in self.reap_terminating_ptys().removals {
                let _ = self.dispatch_deferred_worktree_removal(removal);
            }
            if (self.pending_group_removals.is_empty() && self.folder_removals_waiting() == 0)
                || aborted()
                || Instant::now() >= barrier_deadline
            {
                break;
            }
            on_wait();
            std::thread::sleep(Duration::from_millis(50));
        }
        let worker_deadline = Instant::now()
            + self.individual_close_grace()
            + crate::process_sessions::KILL_SETTLE
            + QUIT_GIT_WAIT;
        while self.removal_workers.iter().any(|w| !w.is_finished())
            && !aborted()
            && Instant::now() < worker_deadline
        {
            on_wait();
            std::thread::sleep(Duration::from_millis(50));
        }
        let unfinished = self.pending_group_removals.len()
            + self.folder_removals_waiting()
            + self
                .removal_workers
                .iter()
                .filter(|w| !w.is_finished())
                .count();
        say(if unfinished == 0 {
            RemovalsNote::finished()
        } else {
            RemovalsNote::unfinished(unfinished)
        });
    }

    /// Finishes the removals an earlier run accepted and never completed: each
    /// runs in a background worker, and an occupied folder is refused and forgotten.
    pub(crate) fn resume_pending_worktree_removals(&mut self) {
        self.resume_pending_worktree_removals_in(|_| true);
    }

    /// [`Self::resume_pending_worktree_removals`] for the removals whose folder
    /// `wanted` takes, leaving those whose folder dux still waits to hear from.
    pub(crate) fn resume_pending_worktree_removals_in(&mut self, wanted: impl Fn(&str) -> bool) {
        let rows = match self.session_store.load_pending_worktree_removals() {
            Ok(rows) => rows,
            Err(err) => {
                crate::logger::error(&format!(
                    "could not read the worktree removals left from the last run: {err:#}"
                ));
                return;
            }
        };
        let rows: Vec<_> = rows
            .into_iter()
            .filter(|row| {
                wanted(&row.managed.worktree_path)
                    && !self.removal_waits_for_its_folder(&row.managed.worktree_path)
            })
            .collect();
        for row in rows {
            // The record outlived the delete (its own removal failed), so the
            // agent is still on screen and its worktree is not dux's to take.
            if self.sessions.iter().any(|s| s.id == row.session_id) {
                crate::logger::warn(&format!(
                    "not finishing the worktree removal of agent {}: the agent is still here",
                    row.session_id
                ));
                self.forget_interrupted_removal(&row);
                continue;
            }
            if let Some(message) =
                self.worktree_occupied_message(&row.session_id, &row.managed.worktree_path)
            {
                crate::logger::warn(&message);
                let _ = self
                    .worker_tx
                    .send(WorkerEvent::PollerStatus(StatusUpdate::warning(message)));
                self.forget_interrupted_removal(&row);
                continue;
            }
            self.spawn_resumed_removal(row);
        }
    }

    fn spawn_resumed_removal(&mut self, row: PendingWorktreeRemoval) {
        let path = crate::home_path::shorten_home(std::path::Path::new(&row.managed.worktree_path));
        let success_label = row.label.clone();
        let success_path = path.clone();
        let failure_label = row.label.clone();
        let failure_path = path.clone();
        let op = crate::engine::status_op(crate::status_text![
            "Finishing the removal of the worktree of deleted agent ",
            q(row.label.clone()),
            " at ",
            q(path),
            ", which dux had not finished when it last quit\u{2026}"
        ])
        .on_success(move |_: &RemovedBranches| {
            crate::engine::Final::info(crate::status_text![
                "Finished removing the worktree of deleted agent ",
                q(success_label.clone()),
                " at ",
                q(success_path.clone()),
                ", which dux had not finished when it last quit."
            ])
        })
        .on_failure(move |err: &StatusText| {
            // STICKY: something is left on disk that the user has to deal
            // with, and the message says what.
            crate::engine::Final::error(crate::status_text![
                "Could not finish removing the worktree of deleted agent ",
                q(failure_label.clone()),
                " at ",
                q(failure_path.clone()),
                ", left over from the last time dux quit: ",
                err.clone()
            ])
            .sticky()
        });
        // The busy goes out on the worker lane ahead of the worker, so it
        // reaches whichever surface drains first and always precedes its final.
        let _ = self
            .worker_tx
            .send(WorkerEvent::PollerStatus(op.pending_status()));
        // Rebuilt from the row so the resumed removal asks the same questions the
        // live run did.
        let row_registry =
            crate::process_sessions::AgentProcessRegistry::from_snapshot(&row.process_registry);
        let folder = std::path::Path::new(&row.managed.worktree_path);
        let standalone = row_registry.standalone_sessions_in(folder);
        let mut sessions = row.process_sessions.clone();
        sessions.extend(row_registry.sessions_in(folder));
        sessions.extend(self.process_sessions_in(folder));
        sessions.retain(|session| !standalone.contains(session));
        sessions.sort_by_key(|session| session.sid);
        sessions.dedup();
        // Sessions an earlier run recorded: a leaderless one is acted on through
        // the processes the delete saw in it, never on its number, and another
        // boot's is void.
        let snapshot = std::sync::OnceLock::new();
        let _ = snapshot.set(row.process_snapshot.clone());
        let processes = RemovalProcesses {
            sessions,
            snapshot: std::sync::Arc::new(snapshot),
            grace: self.individual_close_grace(),
        };
        let registry = row_registry;
        let live = self.process_registry.clone();
        let db_path = self.paths.sessions_db_path.clone();
        // The same claim a delete takes, so nothing new starts in the folder
        // while it is being finished, and a second removal of it joins this one.
        let claim = self
            .removal_coordination
            .ops
            .announce_removal(&row.managed.worktree_path);
        let wait = self.removal_wait();
        let (tx, key) = (self.worker_tx.clone(), Some(op.key().to_string()));
        let reaction = self.spawn_status_op(op, move || {
            let (managed, project_path) = (row.managed.clone(), row.project_path.clone());
            super::events::removal_unless_silent(&managed, &project_path, tx, key, move || {
                let result = perform_deferred_removal_in(
                    &row.session_id,
                    &row.project_path,
                    &row.managed,
                    &row.branches,
                    &processes,
                    super::events::RemovalCoordinationInputs {
                        claim,
                        wait,
                        waiting_tx: None,
                        registry,
                        live,
                        db_path: db_path.clone(),
                    },
                    super::events::RemovalPlace::Worktree,
                );
                super::events::forget_finished_removal(
                    &db_path,
                    &row.session_id,
                    &row.managed,
                    &result,
                );
                result
            })
            .map_err(|reason| StatusText::from(reason.into_prose()))
        });
        // The busy already went out on the worker lane; a worker that never
        // started answers through the same lane, so it gets its final.
        if let crate::engine::EventReaction::Status(status) = reaction
            && status.tone != crate::statusline::StatusTone::Busy
        {
            let _ = self.worker_tx.send(WorkerEvent::PollerStatus(status));
        }
    }
}

impl Engine {
    /// Every PTY dux has a process for in `folder` or inside it, whoever owns
    /// it, read from the engine's own maps rather than the process table.
    pub(crate) fn pty_occupants_in(
        &self,
        folder: &std::path::Path,
    ) -> Vec<(
        Option<crate::process_sessions::ProcessSession>,
        &'static str,
        bool,
    )> {
        self.pty_occupants()
            .into_iter()
            .filter(|(dir, ..)| crate::worktree_ops::folder_contains(folder, dir))
            .map(|(_, session, what, terminating)| (session, what, terminating))
            .collect()
    }

    /// Every PTY dux has a process for, with the folder it started in.
    fn pty_occupants(
        &self,
    ) -> Vec<(
        std::path::PathBuf,
        Option<crate::process_sessions::ProcessSession>,
        &'static str,
        bool,
    )> {
        let mut found = Vec::new();
        for client in self.providers.values() {
            found.push((
                client.spawn_dir().to_path_buf(),
                client.process_session(),
                "an agent running in it",
                false,
            ));
        }
        for terminal in self.companion_terminals.values() {
            found.push((
                terminal.client.spawn_dir().to_path_buf(),
                terminal.client.process_session(),
                "a terminal open in it",
                false,
            ));
        }
        for entry in &self.terminating_ptys {
            found.push((
                entry.client.spawn_dir().to_path_buf(),
                entry.client.process_session(),
                "a process dux started there that is still stopping",
                true,
            ));
        }
        found
    }

    /// Every process session a removal of `folder` must end first: each one dux
    /// registered as started there, and each PTY still running there.
    pub(crate) fn process_sessions_in(
        &self,
        folder: &std::path::Path,
    ) -> Vec<crate::process_sessions::ProcessSession> {
        let mut sessions = self.process_registry.sessions_in(folder);
        sessions.extend(
            self.pty_occupants_in(folder)
                .into_iter()
                .filter_map(|(session, ..)| session),
        );
        sessions.sort_by_key(|session| session.sid);
        sessions.dedup();
        sessions
    }

    /// Every folder something occupies, with why, from the same sources as
    /// [`Self::folder_occupant`], each with the agent it belongs to when it has one.
    pub fn busy_folders(&self) -> Vec<crate::worktree_manager::BusyFolder> {
        let mut found: Vec<crate::worktree_manager::BusyFolder> = self
            .sessions
            .iter()
            .map(|agent| crate::worktree_manager::BusyFolder {
                folder: std::path::PathBuf::from(agent.directory()),
                reason: Occupant::Agent {
                    id: agent.id.clone(),
                    label: agent.display_label(),
                    directory: agent.directory().to_string(),
                    kind: agent.workspace.kind(),
                    exact: false,
                }
                .reason(),
                agent_id: Some(agent.id.clone()),
            })
            .collect();
        found.extend(self.providers.iter().map(|(tab, client)| {
            crate::worktree_manager::BusyFolder {
                folder: client.spawn_dir().to_path_buf(),
                reason: "an agent running in it".to_string(),
                agent_id: self.owning_session_for_tab(tab.as_str()),
            }
        }));
        // A terminal (any agent's, its owner's included) and a process still
        // stopping are something other than the holding agent.
        found.extend(self.companion_terminals.values().map(|terminal| {
            crate::worktree_manager::BusyFolder {
                folder: terminal.client.spawn_dir().to_path_buf(),
                reason: "a terminal open in it".to_string(),
                agent_id: None,
            }
        }));
        found.extend(self.terminating_ptys.iter().map(|entry| {
            crate::worktree_manager::BusyFolder {
                folder: entry.client.spawn_dir().to_path_buf(),
                reason: "a process dux started there that is still stopping".to_string(),
                agent_id: None,
            }
        }));
        found
    }
}

/// The facts [`occupant_in`] decides from, so the engine thread and a removal
/// worker can ask the same question.
pub(crate) struct OccupancyFacts<'a> {
    pub(crate) agents: &'a [crate::model::AgentSession],
    pub(crate) projects: &'a [(String, String)],
    pub(crate) ops: &'a crate::worktree_ops::WorktreeOps,
    pub(crate) ptys: Vec<(
        std::path::PathBuf,
        Option<crate::process_sessions::ProcessSession>,
        &'static str,
        bool,
    )>,
    /// The folders of `agents` and `projects` that do not answer.
    pub(crate) silent: Vec<std::path::PathBuf>,
}

/// The folders of `agents` and `projects` that do not answer a look now. Blocking.
pub(crate) fn silent_among(
    agents: &[crate::model::AgentSession],
    projects: &[(String, String)],
) -> Vec<std::path::PathBuf> {
    crate::folder_wait::unanswered_among(
        agents
            .iter()
            .map(crate::model::AgentSession::directory)
            .chain(projects.iter().map(|(_, path)| path.as_str()))
            .map(std::path::Path::new),
    )
}

/// The one occupancy rule (see [`Engine::folder_occupant`]) on facts handed
/// in, so threads ask it the same way: every test is containment, never equality.
pub(crate) fn occupant_in(
    folder: &std::path::Path,
    removing: Option<&str>,
    stopping: StoppingProcesses,
    facts: &OccupancyFacts<'_>,
) -> Option<Occupant> {
    let spellings = crate::worktree_ops::spellings(folder);
    let inside = |dir: &std::path::Path| {
        if facts.silent.iter().any(|silent| silent == dir) {
            return crate::worktree_ops::known_under(&spellings, dir);
        }
        crate::worktree_ops::folder_contains(folder, dir)
    };
    // What dux last knew of a silent folder decides; one it never learned about
    // may lead into `folder`, so it is in the way.
    let silent_in_the_way = |dir: &str| {
        let dir = std::path::Path::new(dir);
        if !facts.silent.iter().any(|silent| silent == dir)
            || spellings
                .iter()
                .any(|folder| crate::worktree_ops::spelled_under(dir, folder))
        {
            return None;
        }
        match crate::folder_wait::known(dir) {
            Some(_) => inside(dir).then_some(LastKnown::LeadsInside),
            None => Some(LastKnown::Nothing),
        }
    };
    let silent = facts
        .agents
        .iter()
        .filter(|s| Some(s.id.as_str()) != removing)
        .find_map(|agent| {
            silent_in_the_way(agent.directory()).map(|knew| Occupant::Silent {
                kind: "agent",
                name: agent.display_label(),
                directory: agent.directory().to_string(),
                knew,
            })
        })
        .or_else(|| {
            facts.projects.iter().find_map(|(name, path)| {
                silent_in_the_way(path).map(|knew| Occupant::Silent {
                    kind: "project",
                    name: name.clone(),
                    directory: path.clone(),
                    knew,
                })
            })
        });
    if silent.is_some() {
        return silent;
    }
    let agents: Vec<&crate::model::AgentSession> = facts
        .agents
        .iter()
        .filter(|s| Some(s.id.as_str()) != removing)
        .filter(|s| inside(std::path::Path::new(s.directory())))
        .collect();
    if let Some(agent) = agents
        .iter()
        .find(|s| s.workspace.as_managed().is_none())
        .or_else(|| agents.first())
    {
        return Some(Occupant::Agent {
            id: agent.id.clone(),
            label: agent.display_label(),
            directory: agent.directory().to_string(),
            kind: agent.workspace.kind(),
            exact: crate::worktree_ops::spelled_same(
                &crate::worktree_ops::path_key(std::path::Path::new(agent.directory())),
                &crate::worktree_ops::path_key(folder),
            ),
        });
    }
    if let Some((name, path)) = facts
        .projects
        .iter()
        .find(|(_, path)| inside(std::path::Path::new(path)))
    {
        return Some(Occupant::Project {
            name: name.clone(),
            path: path.clone(),
        });
    }
    if facts
        .ops
        .holders(folder)
        .contains(&crate::worktree_ops::WorktreeOpKind::CreateAgent)
    {
        return Some(Occupant::BeingCreated);
    }
    facts
        .ptys
        .iter()
        .filter(|(dir, ..)| inside(dir))
        .find(|(_, _, _, terminating)| {
            !terminating || matches!(stopping, StoppingProcesses::Occupy)
        })
        .map(|(_, _, what, _)| Occupant::Process(what))
}

/// Why the folder dux created for standalone agent `owner` cannot be deleted,
/// or `None`: [`occupant_in`] over the recorded agents and projects.
pub fn created_folder_occupant(
    folder: &std::path::Path,
    owner: &str,
    agents: &[crate::model::AgentSession],
    projects: &[(String, String)],
) -> Option<String> {
    occupant_in(
        folder,
        Some(owner),
        StoppingProcesses::Occupy,
        &OccupancyFacts {
            agents,
            projects,
            ops: &crate::worktree_ops::WorktreeOps::new(),
            ptys: Vec::new(),
            silent: silent_among(agents, projects),
        },
    )
    .map(|occupant| occupant.reason())
}

/// The spellings a path can be stored under without following a link at its
/// end: as written, and with its parent resolved and its own name kept.
fn literal_spellings(path: &std::path::Path) -> Vec<std::path::PathBuf> {
    let lexical: std::path::PathBuf = path.components().collect();
    let mut spellings = vec![lexical];
    if let (Some(parent), Some(name)) = (path.parent(), path.file_name()) {
        spellings.push(crate::worktree_ops::path_key(parent).join(name));
    }
    spellings
}

/// Whether `stored` is the symbolic link at `link` or is recorded through it,
/// compared without following the link under every spelling of both.
pub fn recorded_at_or_through_link(link: &std::path::Path, stored: &std::path::Path) -> bool {
    let links = literal_spellings(link);
    literal_spellings(stored).iter().any(|stored| {
        links
            .iter()
            .any(|link| crate::worktree_ops::spelled_under(stored, link))
    })
}

/// The occupancy rule for deleting or moving a symbolic link: judged at the
/// link's own path, never followed, for anything recorded there or through it.
pub(crate) fn link_occupant_in(
    link: &std::path::Path,
    removing: Option<&str>,
    facts: &OccupancyFacts<'_>,
) -> Option<Occupant> {
    let at = |stored: &str| recorded_at_or_through_link(link, std::path::Path::new(stored));
    if let Some(agent) = facts
        .agents
        .iter()
        .filter(|s| Some(s.id.as_str()) != removing)
        .find(|s| at(s.directory()))
    {
        return Some(Occupant::Agent {
            id: agent.id.clone(),
            label: agent.display_label(),
            directory: agent.directory().to_string(),
            kind: agent.workspace.kind(),
            exact: true,
        });
    }
    if let Some((name, path)) = facts.projects.iter().find(|(_, path)| at(path)) {
        return Some(Occupant::Project {
            name: name.clone(),
            path: path.clone(),
        });
    }
    facts
        .ops
        .holders(link)
        .contains(&crate::worktree_ops::WorktreeOpKind::CreateAgent)
        .then_some(Occupant::BeingCreated)
}

/// [`occupant_in`] from a worker thread, over the agents and projects the
/// session database holds now; a database that cannot be read fails closed.
pub(crate) fn stored_occupant(
    db_path: &std::path::Path,
    ops: &crate::worktree_ops::WorktreeOps,
    folder: &std::path::Path,
    removing: Option<&str>,
) -> Result<Option<Occupant>, String> {
    crate::engine::destructive_guard::assert_off_engine_thread("reading the session database");
    let (agents, projects) = crate::storage::SessionStore::open_live(db_path)
        .and_then(|store| Ok((store.load_sessions()?, store.load_projects()?)))
        .map_err(|e| {
            format!(
                "dux could not read its list of agents and projects to confirm nothing lives in \
                 the folder ({e:#})"
            )
        })?;
    let projects: Vec<(String, String)> = projects
        .into_iter()
        .map(|project| {
            (
                project.name.clone().unwrap_or_else(|| project.path.clone()),
                project.path,
            )
        })
        .collect();
    let facts = OccupancyFacts {
        agents: &agents,
        projects: &projects,
        ops,
        ptys: Vec::new(),
        silent: silent_among(&agents, &projects),
    };
    // An error from a link's target says nothing of the link itself.
    if crate::folder_wait::place_now(folder).is_none_or(|place| place.is_unheard() && !place.link) {
        return Ok(Some(Occupant::NoAnswer));
    }
    // A link is judged at its own path; anything else by containment.
    if is_symlink(folder) {
        return Ok(link_occupant_in(folder, removing, &facts));
    }
    Ok(occupant_in(
        folder,
        removing,
        StoppingProcesses::Occupy,
        &facts,
    ))
}

/// Whether `path` itself is a symbolic link (not followed), as
/// [`crate::folder_wait::is_link`] answers it.
pub(crate) fn is_symlink(path: &std::path::Path) -> bool {
    crate::folder_wait::is_link(path)
}

/// What dux last knew of a folder that does not answer.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum LastKnown {
    /// It leads into the folder asked about.
    LeadsInside,
    /// Nothing: no look has ever answered for it.
    Nothing,
}

/// "the folder <directory> of <kind> <name> did not answer, and" what dux knew of it.
fn silent_occupant(
    kind: &str,
    name: &str,
    directory: &str,
    knew: LastKnown,
) -> crate::prose::Prose {
    crate::prose::Prose::new()
        .text("the folder ")
        .name(crate::home_path::shorten_home(std::path::Path::new(
            directory,
        )))
        .text(format!(" of {kind} "))
        .name(name.to_string())
        .text(match knew {
            LastKnown::LeadsInside => " did not answer, and dux last knew it to lead inside it",
            LastKnown::Nothing => {
                " did not answer, and dux has never learned where it leads, so it may lead inside it"
            }
        })
}

/// The final for an agent delete's removal kept for [`Occupant::Silent`].
fn silent_kept_message(worktree: &str, silent: crate::prose::Prose) -> StatusText {
    let mut text = crate::status_text!["Kept the worktree at ", n(worktree.to_string()), ": "];
    text.push(StatusText::from(silent));
    text.push(
        ". Check that the drive or network share it is on is connected, then remove the \
         worktree from the worktree manager if you still want it gone.",
    );
    text
}

/// What to do about a folder that does not answer, closing the reason it gives.
pub(crate) const RECONNECT: &str =
    "; check that the drive or network share it is on is connected, then try again";

/// The final for an agent delete's removal kept because standalone agent
/// `label` runs in `directory`, at or inside `worktree`.
fn standalone_kept_message(worktree: &str, label: &str, directory: &str) -> StatusText {
    let dir = crate::home_path::shorten_home(std::path::Path::new(directory));
    let mut text = crate::status_text![
        "Kept the worktree at ",
        n(worktree.to_string()),
        ": standalone agent ",
        q(label.to_string()),
        " runs in "
    ];
    if dir == worktree {
        text.push("it");
    } else {
        text.push_name(dir);
        text.push(", inside it");
    }
    text.push(
        ", and dux never removes a standalone agent's folder or stops it to make way. Delete \
         that agent, or move its folder out of the worktree, then remove the worktree from the \
         worktree manager.",
    );
    text
}

/// The final for an agent delete's removal kept because agent `label` runs in
/// `directory`, a worktree the person made, at or inside `worktree`.
fn persons_worktree_kept_message(worktree: &str, label: &str, directory: &str) -> StatusText {
    let dir = crate::home_path::shorten_home(std::path::Path::new(directory));
    let mut text = crate::status_text![
        "Kept the worktree at ",
        n(worktree.to_string()),
        ": agent ",
        q(label.to_string()),
        " runs in "
    ];
    if dir == worktree {
        text.push("it, a worktree you made");
    } else {
        text.push("a worktree you made at ");
        text.push_name(dir);
        text.push(", inside it");
    }
    crate::status_text![
        text,
        ", and dux never removes a worktree you made or stops its agent to make way. Move that \
         worktree out with ",
        n("git worktree move"),
        ", or remove it with ",
        n("git worktree remove"),
        ", then remove this worktree from the worktree manager."
    ]
}

/// Whether processes still stopping in a folder are in the way of removing it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum StoppingProcesses {
    /// The removal ends them first (an agent delete).
    Ended,
    /// They occupy the folder (the worktree manager, which ends nothing).
    Occupy,
}

/// What [`Engine::folder_occupant`] found in the way.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum Occupant {
    Agent {
        id: String,
        label: String,
        directory: String,
        /// The agent's workspace kind, which decides what the person can do about it.
        kind: crate::model::AgentWorkspaceKind,
        /// The agent's folder is the folder asked about, not one inside it.
        exact: bool,
    },
    /// A dux project's repository is the folder, or is inside it.
    Project {
        name: String,
        path: String,
    },
    BeingCreated,
    Process(&'static str),
    /// The folder of an agent or project did not answer, and it leads into the
    /// folder asked about as far as dux knows.
    Silent {
        /// "agent" or "project".
        kind: &'static str,
        name: String,
        directory: String,
        knew: LastKnown,
    },
    /// The folder asked about does not answer itself.
    NoAnswer,
}

impl Occupant {
    /// The kind of thing this occupant is, for telling a person what to do about it.
    pub(crate) fn blocker(&self) -> crate::destructive::Blocker {
        use crate::destructive::Blocker;
        match self {
            Occupant::Agent {
                kind: crate::model::AgentWorkspaceKind::Managed,
                ..
            }
            | Occupant::Project { .. } => Blocker::Nested,
            Occupant::Agent {
                kind: crate::model::AgentWorkspaceKind::External,
                ..
            } => Blocker::PersonsWorktree,
            Occupant::Agent {
                kind: crate::model::AgentWorkspaceKind::Folder,
                ..
            } => Blocker::Standalone,
            Occupant::Process(_) => Blocker::Occupied,
            Occupant::BeingCreated => Blocker::Starting,
            Occupant::Silent { .. } | Occupant::NoAnswer => Blocker::Unreadable,
        }
    }

    /// What the worktree manager answers: an agent whose own worktree this is
    /// holds it; anything else makes it busy, with what.
    pub(crate) fn manager_outcome(
        &self,
        target_folder: &std::path::Path,
    ) -> crate::worktree_manager::RemovalOutcome {
        match self {
            Occupant::Agent {
                exact: true,
                kind: crate::model::AgentWorkspaceKind::Managed,
                ..
            } => crate::worktree_manager::RemovalOutcome::Attached,
            other => crate::worktree_manager::RemovalOutcome::Busy {
                reason: other.reason_for(target_folder),
            },
        }
    }

    /// What is in the way, as structured prose for a refusal. With a `target`
    /// folder, the occupant's own folder is left out of the sentence when it
    /// sits directly there, so none names it twice.
    pub(crate) fn prose_for(&self, target: Option<&std::path::Path>) -> crate::prose::Prose {
        let target_short = target.map(crate::home_path::shorten_home);
        let folder =
            |directory: &str| crate::home_path::shorten_home(std::path::Path::new(directory));
        let at_target = |dir: &str| target_short.as_deref() == Some(dir);
        match self {
            Occupant::Agent {
                label,
                directory,
                kind: crate::model::AgentWorkspaceKind::External,
                ..
            } => {
                let dir = folder(directory);
                let prose = crate::prose::Prose::new()
                    .text("agent ")
                    .quoted(label)
                    .text(" runs in ");
                if at_target(&dir) {
                    prose.text("it, a worktree you made; delete that agent first")
                } else {
                    prose
                        .text("a worktree you made at ")
                        .name(dir)
                        .text("; move that worktree out with ")
                        .name("git worktree move")
                        .text(", or remove it with ")
                        .name("git worktree remove")
                        .text(", first")
                }
            }
            Occupant::Agent {
                label,
                directory,
                kind: crate::model::AgentWorkspaceKind::Folder,
                ..
            } => {
                let dir = folder(directory);
                let mut prose = crate::prose::Prose::new()
                    .text("standalone agent ")
                    .quoted(label)
                    .text(" runs in ");
                if at_target(&dir) {
                    prose.push_text("it");
                } else {
                    prose.push_name(dir);
                }
                prose.text("; delete that agent, or move its folder out, first")
            }
            Occupant::Agent {
                label,
                directory,
                kind: crate::model::AgentWorkspaceKind::Managed,
                ..
            } => {
                let dir = folder(directory);
                let mut prose = crate::prose::Prose::new().text("agent ").quoted(label);
                if at_target(&dir) {
                    prose.push_text(" owns it");
                } else {
                    prose.push_text(" has its worktree at ");
                    prose.push_name(dir);
                }
                prose.text("; delete that agent first")
            }
            Occupant::Project { name, path } => {
                let dir = folder(path);
                let mut prose = crate::prose::Prose::new()
                    .text("project ")
                    .quoted(name)
                    .text(" has its repository ");
                if at_target(&dir) {
                    prose.push_text("here");
                } else {
                    prose.push_text("at ");
                    prose.push_name(dir);
                }
                prose.text("; remove the project from dux first")
            }
            Occupant::BeingCreated => crate::prose::Prose::from("an agent is being created in it"),
            Occupant::Process(what) => crate::prose::Prose::from(*what),
            Occupant::Silent {
                kind,
                name,
                directory,
                knew,
            } => silent_occupant(kind, name, directory, *knew).text(RECONNECT),
            Occupant::NoAnswer => crate::prose::Prose::from("it did not answer").text(RECONNECT),
        }
    }

    /// Why a folder dux created for a deleted agent stays because of this, as the end of a
    /// sentence about `target`. Another agent there is named, never offered for deletion.
    pub(crate) fn created_folder_reason(&self, target: &std::path::Path) -> crate::prose::Prose {
        // The deleted agent leaves nothing to try again, so what to do is the final's.
        let (label, directory) = match self {
            Occupant::Agent {
                label, directory, ..
            } => (label, directory),
            Occupant::Silent {
                kind,
                name,
                directory,
                knew,
            } => return silent_occupant(kind, name, directory, *knew),
            Occupant::NoAnswer => return crate::prose::Prose::from("it did not answer"),
            Occupant::Project { .. } | Occupant::BeingCreated | Occupant::Process(_) => {
                return self.prose_for(Some(target));
            }
        };
        let dir = crate::home_path::shorten_home(std::path::Path::new(directory));
        let prose = crate::prose::Prose::new()
            .text("agent ")
            .name(label.clone());
        if dir == crate::home_path::shorten_home(target) {
            prose.text(" still works in it")
        } else {
            prose.text(" still works in ").name(dir).text(", inside it")
        }
    }

    /// Why a folder dux created for a deleted agent stays, at `target`.
    pub(crate) fn created_folder_kept(
        &self,
        target: &std::path::Path,
    ) -> crate::agent_folders::FolderKept {
        crate::agent_folders::FolderKept::untouched_then(
            self.created_folder_reason(target),
            self.created_folder_next(),
        )
    }

    /// What the person can do about a folder dux created that stays because of this.
    pub(crate) fn created_folder_next(&self) -> crate::agent_folders::KeptNext {
        use crate::agent_folders::KeptNext;
        match self {
            Occupant::Agent { .. } => KeptNext::LeaveItForAnotherAgent,
            Occupant::Silent { .. } => KeptNext::CheckTheSilentFolder,
            Occupant::NoAnswer => KeptNext::ReconnectThenDeleteYourself,
            Occupant::Project { .. } | Occupant::BeingCreated | Occupant::Process(_) => {
                KeptNext::DeleteYourself
            }
        }
    }

    /// What is in the way, as a phrase for the manager's row and refusal.
    pub(crate) fn reason(&self) -> String {
        self.prose_for(None).plain()
    }

    /// What is in the way of removing `target_folder`, carrying whether the
    /// reason already tells the user what to do and omitting `target_folder`
    /// when the occupant sits directly at it so sentences never name it twice.
    pub(crate) fn reason_for(&self, target_folder: &std::path::Path) -> super::events::KeptReason {
        let phrase = self.prose_for(Some(target_folder));
        match self {
            Occupant::Agent { .. }
            | Occupant::Project { .. }
            | Occupant::Silent { .. }
            | Occupant::NoAnswer => super::events::KeptReason::AlreadyInstructs(phrase),
            Occupant::BeingCreated | Occupant::Process(_) => {
                super::events::KeptReason::NeedsInstruction(phrase)
            }
        }
    }

    /// The final for an agent delete's removal kept because of this.
    fn kept_message(&self, worktree: &str) -> StatusText {
        match self {
            Occupant::Agent {
                label,
                directory,
                kind: crate::model::AgentWorkspaceKind::External,
                ..
            } => persons_worktree_kept_message(worktree, label, directory),
            Occupant::Agent {
                label,
                directory,
                kind: crate::model::AgentWorkspaceKind::Folder,
                ..
            } => standalone_kept_message(worktree, label, directory),
            Occupant::Agent {
                label,
                directory,
                exact: false,
                ..
            } => crate::status_text![
                "Kept the worktree at ",
                n(worktree.to_string()),
                ": agent ",
                q(label.clone()),
                " has its own worktree at ",
                n(crate::home_path::shorten_home(std::path::Path::new(
                    directory
                ))),
                ", inside it, and removing this one would delete that one too. Delete that \
                 agent first, then remove this worktree from the worktree manager."
            ],
            Occupant::Agent { label, .. } => crate::status_text![
                "Kept the worktree at ",
                n(worktree.to_string()),
                ": agent ",
                q(label.clone()),
                " started working in it while this agent was shutting down. Remove it from \
                 the worktree manager if you still want it gone."
            ],
            Occupant::Project { name, path } => {
                let dir = crate::home_path::shorten_home(std::path::Path::new(path));
                let mut text = crate::status_text![
                    "Kept the worktree at ",
                    n(worktree.to_string()),
                    ": project ",
                    q(name.clone()),
                    " has its repository "
                ];
                if dir == worktree {
                    text.push("here");
                } else {
                    text.push("at ");
                    text.push_name(dir);
                    text.push(", inside it");
                }
                text.push(
                    ", and removing the worktree would delete that repository too. Remove the \
                     project from dux first.",
                );
                text
            }
            Occupant::BeingCreated => crate::status_text![
                "Kept the worktree at ",
                n(worktree.to_string()),
                ": an agent is being created in it while this agent was shutting down. Remove \
                 it from the worktree manager if you still want it gone."
            ],
            Occupant::Process(what) => crate::status_text![
                "Kept the worktree at ",
                n(worktree.to_string()),
                format!(
                    ": {what}. Remove it from the worktree manager once that has stopped, if \
                     you still want it gone."
                )
            ],
            Occupant::Silent {
                kind,
                name,
                directory,
                knew,
            } => silent_kept_message(worktree, silent_occupant(kind, name, directory, *knew)),
            Occupant::NoAnswer => silent_kept_message(worktree, "it did not answer".into()),
        }
    }
}

impl Engine {
    /// What a worker that pulls into or switches a checkout needs to refuse a
    /// move that would make git delete a folder something lives in.
    pub(crate) fn spawn_gate(&self) -> crate::process_sessions::SpawnGate {
        crate::process_sessions::SpawnGate::new(
            self.process_registry.clone(),
            self.removal_coordination.ops.clone(),
        )
    }

    /// The guard every checkout move and folder removal coordinate through.
    pub fn checkout_move_guard(&self) -> crate::checkout_move::CheckoutMoveGuard {
        crate::checkout_move::CheckoutMoveGuard::new(
            self.process_registry.clone(),
            self.paths.sessions_db_path.clone(),
            self.removal_coordination.ops.clone(),
            self.sessions.clone(),
            self.project_name_paths(),
            self.pty_occupants(),
        )
    }

    /// Everything that would make deleting or moving `target` destroy something
    /// in use; the one rule every destructive file operation asks.
    pub fn destructive_check(
        &self,
        target: &std::path::Path,
    ) -> crate::destructive::DestructiveCheck {
        // The caller may be any thread; the worker that clears the check asks the disk.
        let _quiet = crate::folder_wait::ask_nothing();
        // Asked once, so every answer below is about the same kind of entry.
        let link = is_symlink(target);
        let occupant = if link {
            // A link: what is recorded at the link's own path or through it,
            // never what its target holds (that stays where it is).
            let projects: Vec<(String, String)> = self.project_name_paths();
            link_occupant_in(
                target,
                None,
                &OccupancyFacts {
                    agents: &self.sessions,
                    projects: &projects,
                    ops: &self.removal_coordination.ops,
                    ptys: Vec::new(),
                    silent: Vec::new(),
                },
            )
        } else {
            self.folder_occupant(target, None, StoppingProcesses::Occupy)
        };
        let occupant = occupant
            .map(|occupant| occupant.prose_for(Some(target)))
            .or_else(|| {
                // Operations running in a link's target are not in a link
                // removal's way: the target stays.
                if link {
                    return None;
                }
                let holders = self.removal_coordination.ops.holders(target);
                (!holders.is_empty()).then(|| {
                    crate::prose::Prose::new().text(format!(
                        "{} is running in it",
                        crate::worktree_ops::describe_holders(&holders)
                    ))
                })
            });
        let sessions = if link {
            self.process_registry
                .sessions_matching(|folder| recorded_at_or_through_link(target, folder))
        } else {
            let mut sessions = self.process_registry.sessions_in(target);
            sessions.extend(self.process_registry.standalone_sessions_in(target));
            sessions
        };
        let known = self.process_registry.survivors_of(&sessions);
        crate::destructive::DestructiveCheck::new(
            target,
            occupant,
            sessions,
            known,
            self.process_registry.clone(),
            self.paths.sessions_db_path.clone(),
            self.removal_coordination.ops.clone(),
        )
        .telling(self.worker_tx.clone())
    }
}
