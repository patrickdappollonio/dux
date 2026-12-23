//! `Engine::spawn_command_worker`, the unified spawn primitive for command-side
//! workers. Owns in-flight marking, busy-status FIFO delivery through the worker
//! channel, and panic recovery via a synthesised completion event.

use std::panic::AssertUnwindSafe;
use std::sync::mpsc::Sender;
use std::thread;

use crate::engine::events::EventReaction;
use crate::engine::{Engine, InFlightKey, StatusUpdate};
use crate::worker::WorkerEvent;

/// Specification for a single command-worker spawn. Constructed by the
/// `Command::*` arm that wants the worker, consumed by
/// `Engine::spawn_command_worker`.
pub struct CommandWorkerSpec {
    /// Short human-readable label. Used as a thread-name suffix and as the
    /// log prefix on any panic.
    pub label: String,
    /// `Some` when the command guards re-entry through `in_flight`; the
    /// primitive marks the key, and the worker's completion handler clears it.
    pub(crate) in_flight_key: Option<InFlightKey>,
    /// Status to enqueue on the worker channel before the worker thread starts.
    pub(crate) busy_status: Option<StatusUpdate>,
    /// Reaction returned to the caller when `in_flight_key` is already in
    /// flight. `None` falls back to a generic warning naming the label.
    pub(crate) already_running_status: Option<StatusUpdate>,
    /// Builds the completion event posted when the worker panics; it must route
    /// through the failure path that clears the in-flight key. `None` only logs.
    pub(crate) panic_event: Option<Box<dyn FnOnce(String) -> WorkerEvent + Send>>,
}

impl std::fmt::Debug for CommandWorkerSpec {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("CommandWorkerSpec")
            .field("label", &self.label)
            .field("in_flight_key", &self.in_flight_key)
            .field("busy_status", &self.busy_status)
            .field("already_running_status", &self.already_running_status)
            .finish_non_exhaustive()
    }
}

/// Whether a status op's completion has the surfaces read the changed-files
/// listing again.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum ChangedFiles {
    /// The work changed files, so the listing is read again.
    ReadAgain,
    /// The listing stays as it is.
    Unchanged,
}

/// Format a `Box<dyn Any + Send>` panic payload as a human-readable string,
/// matching the `&str` and `String` cases the default panic hook surfaces.
pub fn format_panic_payload(payload: &(dyn std::any::Any + Send)) -> String {
    if let Some(s) = payload.downcast_ref::<&'static str>() {
        (*s).to_string()
    } else if let Some(s) = payload.downcast_ref::<String>() {
        s.clone()
    } else {
        "non-string panic payload".to_string()
    }
}

impl Engine {
    /// Spawn a command-side worker with unified in-flight, busy-status, and
    /// panic safety; see `CommandWorkerSpec` for the per-site fields.
    ///
    /// Answers with the already-running status, the spawn error, or `Nothing`.
    pub(crate) fn spawn_command_worker<F>(
        &mut self,
        spec: CommandWorkerSpec,
        job: F,
    ) -> EventReaction
    where
        F: FnOnce(Sender<WorkerEvent>) + Send + 'static,
    {
        // 1. In-flight guard.
        if let Some(ref key) = spec.in_flight_key
            && self.is_in_flight(key)
        {
            let status = spec.already_running_status.unwrap_or_else(|| {
                StatusUpdate::warning(format!("{} is already running.", spec.label))
            });
            return EventReaction::Status(status);
        }
        if let Some(ref key) = spec.in_flight_key {
            self.mark_in_flight(key.clone());
        }

        // 2. Post the busy before spawning, so mpsc FIFO puts it ahead of this
        //    worker's events; another worker on the shared channel can still post first.
        let worker_tx = self.worker_tx.clone();
        let mut busy_key = None;
        if let Some(mut busy) = spec.busy_status {
            // Stamp the command origin so a web operation's busy reaches only its connection.
            busy.scope = self.current_origin.clone();
            // A keyed busy from here is an operation the engine waits on, so record
            // it live for heartbeats; this covers every keyed caller of the primitive.
            if let Some(key) = busy.key.clone() {
                self.register_status_key(&key);
                self.worker_busy_key = Some(key.clone());
                busy_key = Some(key);
            }
            let _ = worker_tx.send(WorkerEvent::CommandWorkerStarted(busy));
        }

        // 3. Spawn with catch_unwind; on panic, log and post the synthesised
        //    completion so the normal failure handler clears the key.
        let label = spec.label.clone();
        let panic_event = spec.panic_event;
        let key_for_panic = spec.in_flight_key.clone();
        let tx_for_job = worker_tx.clone();
        let label_for_thread = label.clone();
        let label_for_log = label.clone();

        #[cfg(any(test, feature = "test-support"))]
        let injected = take_injected_spawn_failure();
        #[cfg(not(any(test, feature = "test-support")))]
        let injected = false;
        let spawn_result = if injected {
            Err(std::io::Error::other("injected test failure"))
        } else {
            thread::Builder::new()
            .name(format!("dux-cmd-{label_for_thread}"))
            .spawn(move || {
                // AssertUnwindSafe: the job's captured state is owned by this
                // thread, and the synthesised completion clears any key it left set.
                let result = std::panic::catch_unwind(AssertUnwindSafe(|| {
                    job(tx_for_job);
                }));
                if let Err(payload) = result {
                    let reason = format_panic_payload(&*payload);
                    crate::logger::error(&format!(
                        "spawn_command_worker[{label_for_log}] panicked: {reason}",
                    ));
                    if let Some(builder) = panic_event {
                        let _ = worker_tx.send(builder(reason));
                    } else if let Some(key) = key_for_panic {
                        crate::logger::error(&format!(
                            "spawn_command_worker[{label_for_log}] has no panic_event; in-flight key {key:?} will not be cleared automatically",
                        ));
                    }
                }
            })
            .map(|_| ())
        };

        match spawn_result {
            Ok(()) => EventReaction::Nothing,
            Err(err) => {
                if let Some(key) = &spec.in_flight_key {
                    self.clear_in_flight(key);
                }
                // quote-ok: a background worker label is not a listed kind of name.
                let msg = format!("Could not start background worker '{label}': {err}");
                crate::logger::error(&msg);
                let Some(key) = busy_key else {
                    return EventReaction::Status(StatusUpdate::error(msg));
                };
                // The busy is already on the channel and no worker will answer it,
                // so send the error on its key and abandon the op.
                self.abandon_status_op(&key);
                let error = StatusUpdate::error(msg)
                    .with_key(key)
                    .with_scope(self.current_origin.clone());
                let _ = self
                    .worker_tx
                    .send(WorkerEvent::CommandWorkerStarted(error));
                EventReaction::Nothing
            }
        }
    }

    /// Give up on the operation behind a status key: retire its liveness
    /// registration and drop any pending op, for paths that abandon it before a final.
    pub(crate) fn abandon_status_op(&mut self, key: &str) {
        self.retire_status_key(key);
        self.pending_create_ops.remove(key);
        self.pending_web_checkout_ops.remove(key);
        self.pending_change_base_ops.remove(key);
        self.pending_web_add_project_ops.remove(key);
        self.pending_web_pr_lookup_ops.remove(key);
        self.pending_pr_attach_ops.remove(key);
    }

    /// Dispatch a keyed tri-state operation: emit its pending Busy, run `work`
    /// off-thread, and ship the resolved keyed final back via `StatusOpCompleted`.
    pub fn spawn_status_op<T, E, F>(
        &mut self,
        op: crate::engine::StatusOp<T, E>,
        work: F,
    ) -> EventReaction
    where
        T: Send + 'static,
        E: Send + 'static,
        F: FnOnce() -> Result<T, E> + Send + 'static,
    {
        self.spawn_status_op_with(op, work, ChangedFiles::Unchanged)
    }

    /// [`Self::spawn_status_op`] for work that changes `worktree`'s files: it runs
    /// after earlier changes there, holds the turn it is handed until it lets
    /// it go, and its completion refreshes the listing. With its turn it first
    /// confirms the folder is still what the agent's verdict says, and does
    /// nothing else when it is not, refusing as not having done `doing`.
    pub(crate) fn spawn_changes_op<T, E, F>(
        &mut self,
        worktree: &std::path::Path,
        doing: &'static str,
        op: crate::engine::StatusOp<T, E>,
        work: F,
    ) -> EventReaction
    where
        T: Send + 'static,
        E: From<crate::engine::FolderRefused> + Send + 'static,
        F: FnOnce(crate::changes_lane::Turn) -> Result<T, E> + Send + 'static,
    {
        let ticket = crate::changes_lane::ticket(worktree);
        let check = self.git_check_at(worktree, doing);
        self.spawn_status_op_with(
            op,
            move || {
                let turn = ticket.wait();
                if let Some(check) = check? {
                    check.confirm(doing)?;
                }
                work(turn)
            },
            ChangedFiles::ReadAgain,
        )
    }

    fn spawn_status_op_with<T, E, F>(
        &mut self,
        op: crate::engine::StatusOp<T, E>,
        work: F,
        changed_files: ChangedFiles,
    ) -> EventReaction
    where
        T: Send + 'static,
        E: Send + 'static,
        F: FnOnce() -> Result<T, E> + Send + 'static,
    {
        // Stamp the origin onto the pending busy and capture it for the final:
        // `current_origin` is reset by the time the worker completes.
        let origin = self.current_origin.clone();
        let pending = op.pending_status().with_scope(origin.clone());
        let key_for_spawn_fail = op.key().to_string();
        let key_for_panic = key_for_spawn_fail.clone();
        let tx = self.worker_tx.clone();
        // Every status op is an operation the engine waits on, so record its key
        // live; these ops have no registry of their own to enumerate.
        self.register_status_key(&key_for_spawn_fail);

        #[cfg(any(test, feature = "test-support"))]
        let injected = take_injected_spawn_failure();
        #[cfg(not(any(test, feature = "test-support")))]
        let injected = false;
        let spawn_result = if injected {
            Err(std::io::Error::other("injected test failure"))
        } else {
            thread::Builder::new()
                .name("dux-status-op".into())
                .spawn(move || {
                    let resolved = match std::panic::catch_unwind(AssertUnwindSafe(|| {
                        let result = work();
                        op.resolve(&result)
                    })) {
                        Ok(r) => r,
                        Err(payload) => {
                            let reason = format_panic_payload(&*payload);
                            crate::logger::error(&format!("status-op worker panicked: {reason}"));
                            crate::engine::ResolvedFinal::error(
                                key_for_panic,
                                format!("Worker panicked: {reason}"),
                            )
                        }
                    }
                    .with_scope(origin);
                    let _ = tx.send(WorkerEvent::StatusOpCompleted { resolved });
                    if changed_files == ChangedFiles::ReadAgain {
                        let _ = tx.send(WorkerEvent::WorktreeFilesChanged);
                    }
                })
                .map(|_| ())
        };

        match spawn_result {
            // Apply the pending Busy now; the worker will follow with its final.
            Ok(()) => EventReaction::Status(pending),
            Err(err) => {
                // Spawn failed, so the returned busy is replaced by its keyed error.
                let msg = format!("Could not start background worker: {err}");
                crate::logger::error(&msg);
                self.retire_status_key(&key_for_spawn_fail);
                EventReaction::Status(StatusUpdate::error(msg).with_key(key_for_spawn_fail))
            }
        }
    }
}

/// Outcome of a `spawn_background_worker` call; a synchronous spawn failure fires
/// no completion event, so the caller needs this to unwind optimistic state.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BackgroundSpawn {
    /// The worker thread started; its completion or synthesised panic event
    /// will follow through `worker_tx`.
    Spawned,
    /// Skipped because the in-flight key was already present; no event fires.
    /// A path that guards re-entry itself never reaches this.
    AlreadyInFlight,
    /// `thread::Builder::spawn` failed synchronously. The key is cleared, but no
    /// completion fires, so the caller must unwind its optimistic state.
    SpawnFailed,
}

/// Specification for a one-shot background-worker spawn, used by
/// `Engine::spawn_background_worker`; panic safety applies, with no busy status.
pub struct BackgroundWorkerSpec {
    /// Short human-readable label. Used as a thread-name suffix and as the
    /// log prefix on any panic.
    pub label: String,
    /// Most background workers have no in-flight tracking. The option exists
    /// for the few that legitimately need single-instance semantics.
    pub(crate) in_flight_key: Option<InFlightKey>,
    /// Posted on `worker_tx` if the worker panics, so its handler can clear the
    /// in-flight key. `None` only logs, for workers with no failure variant.
    pub(crate) panic_event: Option<Box<dyn FnOnce(String) -> WorkerEvent + Send>>,
}

impl std::fmt::Debug for BackgroundWorkerSpec {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("BackgroundWorkerSpec")
            .field("label", &self.label)
            .field("in_flight_key", &self.in_flight_key)
            .finish_non_exhaustive()
    }
}

impl Engine {
    /// Spawn a one-shot background worker with panic safety and optional
    /// in-flight tracking; see `BackgroundWorkerSpec` for the fields.
    ///
    /// There is no `EventReaction`; a synchronous spawn failure clears the key.
    pub(crate) fn spawn_background_worker<F>(
        &mut self,
        spec: BackgroundWorkerSpec,
        job: F,
    ) -> BackgroundSpawn
    where
        F: FnOnce(Sender<WorkerEvent>) + Send + 'static,
    {
        // 1. In-flight guard, a defensive backstop: the user-facing re-entry guard
        //    belongs at the call site, and this only logs.
        if let Some(ref key) = spec.in_flight_key
            && self.is_in_flight(key)
        {
            crate::logger::debug(&format!(
                "spawn_background_worker[{}] skipped: {key:?} already in flight",
                spec.label,
            ));
            return BackgroundSpawn::AlreadyInFlight;
        }
        if let Some(ref key) = spec.in_flight_key {
            self.mark_in_flight(key.clone());
        }

        // Test-only: take the same exit a synchronous spawn failure takes, without
        // exhausting the process table; no completion event fires on this path.
        #[cfg(any(test, feature = "test-support"))]
        let injected = {
            #[cfg(test)]
            let field = std::mem::take(&mut self.force_worker_spawn_failure);
            #[cfg(not(test))]
            let field = false;
            field || take_injected_spawn_failure()
        };
        #[cfg(not(any(test, feature = "test-support")))]
        let injected = false;
        if injected {
            if let Some(key) = &spec.in_flight_key {
                self.clear_in_flight(key);
            }
            crate::logger::error(&format!(
                "spawn_background_worker[{}] failed to spawn thread: injected test failure",
                spec.label,
            ));
            return BackgroundSpawn::SpawnFailed;
        }

        // 2. Spawn with catch_unwind; on panic, log and post the synthesised
        //    completion so the normal failure handler clears the key.
        let worker_tx = self.worker_tx.clone();
        let label = spec.label.clone();
        let panic_event = spec.panic_event;
        let key_for_panic = spec.in_flight_key.clone();
        let label_for_thread = label.clone();
        let label_for_log = label.clone();
        let tx_for_job = worker_tx.clone();

        let spawn_result = thread::Builder::new()
            .name(format!("dux-bg-{label_for_thread}"))
            .spawn(move || {
                // AssertUnwindSafe: the job's state is owned by this thread, and
                // the synthesised completion clears any key a panic left set.
                let result = std::panic::catch_unwind(AssertUnwindSafe(|| {
                    job(tx_for_job);
                }));
                if let Err(payload) = result {
                    let reason = format_panic_payload(&*payload);
                    crate::logger::error(&format!(
                        "spawn_background_worker[{label_for_log}] panicked: {reason}",
                    ));
                    if let Some(builder) = panic_event {
                        let _ = worker_tx.send(builder(reason));
                    } else if let Some(key) = key_for_panic {
                        crate::logger::error(&format!(
                            "spawn_background_worker[{label_for_log}] has no panic_event; in-flight key {key:?} will not be cleared automatically",
                        ));
                    }
                }
            });

        if let Err(err) = spawn_result {
            if let Some(key) = &spec.in_flight_key {
                self.clear_in_flight(key);
            }
            crate::logger::error(&format!(
                "spawn_background_worker[{label}] failed to spawn thread: {err}",
            ));
            return BackgroundSpawn::SpawnFailed;
        }
        BackgroundSpawn::Spawned
    }
}

/// Specification for a long-running loop-worker spawn, used by
/// `Engine::spawn_loop_worker`; the body runs once per tick.
#[derive(Debug)]
pub struct LoopWorkerSpec {
    /// Short label, used for the thread name, the panic log prefix and the status key.
    pub label: String,
    /// The consumer-facing noun phrase for what the worker keeps up to date
    /// ("branch status updates"), which a user loses when it dies or never starts.
    pub feature: String,
    /// What the user can do when this worker will not start, from the `REMEDY_*`
    /// constants; only the call site knows whether anything retries it.
    pub remedy: String,
}

/// Per-iteration return value for a `spawn_loop_worker` body. `Continue` runs
/// another iteration; `Break` exits the loop.
#[derive(Debug)]
pub enum LoopControl {
    /// Run another iteration.
    Continue,
    /// Stop the loop.
    Break,
}

impl Engine {
    /// Spawn a long-running loop worker that survives per-iteration panics: each
    /// iteration is `catch_unwind`ed, and a panic is logged and the loop continues.
    ///
    /// Returns whether the thread started; a caller holding a single-instance
    /// slot for the loop must release it on `false`.
    pub(crate) fn spawn_loop_worker<F>(&self, spec: LoopWorkerSpec, mut body: F) -> bool
    where
        F: FnMut(&Sender<WorkerEvent>) -> LoopControl + Send + 'static,
    {
        let worker_tx = self.worker_tx.clone();
        let label = spec.label;
        let feature = spec.feature;
        let remedy = spec.remedy;
        let label_for_thread = label.clone();
        let feature_for_spawn = feature.clone();

        // Test-only: take the same exit a synchronous spawn failure takes, without
        // exhausting the process table; a single-instance slot must be released.
        #[cfg(any(test, feature = "test-support"))]
        let injected = {
            #[cfg(test)]
            let field = self
                .force_loop_worker_spawn_failure
                .swap(false, std::sync::atomic::Ordering::SeqCst);
            #[cfg(not(test))]
            let field = false;
            field || take_injected_spawn_failure()
        };
        #[cfg(not(any(test, feature = "test-support")))]
        let injected = false;
        if injected {
            crate::logger::error(&format!(
                "spawn_loop_worker[{label}] failed to spawn thread: injected test failure",
            ));
            let _ = worker_tx.send(WorkerEvent::PollerStatus(
                crate::poller_status::spawn_failed(
                    &label,
                    &feature,
                    "injected test failure",
                    &remedy,
                ),
            ));
            return false;
        }

        let spawn_result = thread::Builder::new()
            .name(format!("dux-loop-{label_for_thread}"))
            .spawn(move || {
                // Only the FIRST panic of a streak is reported: the loop retries with
                // no backoff, and the log keeps every one.
                let mut reported = false;
                // Clean iterations since that report; a worker that ran cleanly for a
                // streak and broke again is a new failure worth reporting.
                let mut clean_iterations = 0u32;
                loop {
                    // AssertUnwindSafe: the body's state is owned by this thread, so
                    // a panic strands at most that state and the next iteration runs.
                    let result =
                        std::panic::catch_unwind(AssertUnwindSafe(|| body(&worker_tx)));
                    match result {
                        Ok(LoopControl::Continue) => {
                            if reported {
                                clean_iterations += 1;
                                if clean_iterations
                                    >= crate::poller_status::REARM_AFTER_SUCCESSES
                                {
                                    reported = false;
                                    clean_iterations = 0;
                                }
                            }
                        }
                        Ok(LoopControl::Break) => break,
                        Err(payload) => {
                            clean_iterations = 0;
                            let reason = format_panic_payload(&*payload);
                            crate::logger::error(&format!(
                                "spawn_loop_worker[{label}] iteration panicked, continuing: {reason}",
                            ));
                            if !reported {
                                reported = true;
                                let _ = worker_tx.send(WorkerEvent::PollerStatus(
                                    crate::poller_status::restarted(&label, &feature),
                                ));
                            }
                        }
                    }
                }
            });

        if let Err(err) = spawn_result {
            crate::logger::error(&format!(
                "spawn_loop_worker[{label_for_thread}] failed to spawn thread: {err}",
            ));
            // Nothing retries this worker, so the user is told rather than left
            // watching a list that quietly stopped moving.
            self.post_status(crate::poller_status::spawn_failed(
                &label_for_thread,
                &feature_for_spawn,
                &err.to_string(),
                &remedy,
            ));
            return false;
        }
        true
    }
}

/// Start a named engine-side thread whose caller has already registered its
/// bookkeeping, returning the spawn error so the caller can answer it.
pub(crate) fn spawn_engine_thread<F>(name: &str, f: F) -> std::io::Result<thread::JoinHandle<()>>
where
    F: FnOnce() + Send + 'static,
{
    #[cfg(any(test, feature = "test-support"))]
    if take_injected_spawn_failure() {
        return Err(std::io::Error::other("injected test failure"));
    }
    thread::Builder::new().name(name.to_string()).spawn(f)
}

#[cfg(any(test, feature = "test-support"))]
thread_local! {
    static FAIL_NEXT_SPAWN: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
}

/// Make the next worker spawn on THIS thread (background, loop or status op) fail
/// the way a real `thread::Builder::spawn` failure does, without exhausting the table.
#[cfg(any(test, feature = "test-support"))]
pub fn fail_next_worker_spawn() {
    FAIL_NEXT_SPAWN.with(|flag| flag.set(true));
}

#[cfg(any(test, feature = "test-support"))]
fn take_injected_spawn_failure() -> bool {
    FAIL_NEXT_SPAWN.with(|flag| flag.replace(false))
}

#[cfg(test)]
mod spawn_command_worker_tests {
    use super::CommandWorkerSpec;
    use crate::engine::StatusUpdate;
    use crate::engine::events::EventReaction;
    use crate::engine::test_support::test_engine;
    use crate::statusline::StatusTone;

    /// The busy is queued on the worker channel before the spawn, so a failed
    /// spawn's error has to reach the surfaces after it rather than ahead.
    #[test]
    fn a_failed_spawn_leaves_its_error_after_the_queued_busy() {
        let (mut engine, _tmp) = test_engine();
        let busy = StatusUpdate::busy("Doing the thing").with_key("op-key");
        crate::engine::fail_next_worker_spawn();
        let reaction = engine.spawn_command_worker(
            CommandWorkerSpec {
                label: "thing".to_string(),
                in_flight_key: None,
                busy_status: Some(busy),
                already_running_status: None,
                panic_event: None,
            },
            |_tx| {},
        );
        let mut applied = Vec::new();
        if let EventReaction::Status(status) = reaction {
            applied.push(status);
        }
        while let Ok(event) = engine.worker_rx.try_recv() {
            if let EventReaction::Status(status) = engine.process_worker_event(event) {
                applied.push(status);
            }
        }
        let last = applied
            .iter()
            .rev()
            .find(|s| s.key.as_deref() == Some("op-key"))
            .expect("a status on the key");
        assert_eq!(last.tone, StatusTone::Error, "{applied:?}");
        assert!(last.message.contains("injected test failure"), "{last:?}");
        assert!(!engine.status_op_is_live("op-key"));
    }
}

#[cfg(test)]
mod format_panic_payload_tests {
    use super::format_panic_payload;

    fn payload_of(f: impl FnOnce() + std::panic::UnwindSafe) -> Box<dyn std::any::Any + Send> {
        std::panic::catch_unwind(f).expect_err("the closure panics")
    }

    #[test]
    fn a_panic_payload_reads_as_its_message_or_says_it_has_none() {
        let literal = payload_of(|| panic!("a literal message"));
        let formatted = payload_of(|| panic!("a {} message", "formatted"));
        let other = payload_of(|| std::panic::panic_any(7_u8));
        assert_eq!(format_panic_payload(&*literal), "a literal message");
        assert_eq!(format_panic_payload(&*formatted), "a formatted message");
        assert_eq!(format_panic_payload(&*other), "non-string panic payload");
    }
}
