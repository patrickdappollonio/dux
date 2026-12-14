//! One ordered, off-thread, atomic config writer per process.

use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::mpsc::{self, Receiver, RecvTimeoutError, Sender, SyncSender};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

use crate::config::Config;
use crate::config_write::{Durability, SaveBase, save_config_three_way_renaming, union_seen};
use crate::worker::WorkerEvent;

const QUIET_WINDOW: Duration = Duration::from_millis(250);
/// How long an eager save waits for the writer. Tests, here and in the crates built
/// on `test-support`, wait far longer, so only a hung writer fails them.
const EAGER_TIMEOUT: Duration = if cfg!(any(test, feature = "test-support")) {
    Duration::from_secs(60)
} else {
    Duration::from_secs(2)
};
const FLUSH_TIMEOUT: Duration = Duration::from_secs(2);
/// How long a followed save may wait: past the write lock's own wait for the
/// write ahead of it and then for itself, with room for the disk.
const LATE_SAVE_LIMIT: Duration = Duration::from_secs(30);

/// A write queued for the writer thread, the lane its result goes back on, and
/// the lazy save that was waiting in the slot when it was queued.
type QueuedWrite = (
    Box<dyn FnOnce() -> anyhow::Result<()> + Send>,
    SyncSender<anyhow::Result<()>>,
    Option<Box<(u64, Config)>>,
);

enum WriteMsg {
    /// A lazy save is waiting in the [`LazySlot`].
    Lazy,
    Eager {
        /// Its place among every save, lazy ones included.
        seq: u64,
        config: Box<Config>,
        /// Providers this save renames, old name to new.
        provider_renames: Vec<(String, String)>,
        reply: SyncSender<Result<(), String>>,
        ticket: Ticket,
    },
    Flush(SyncSender<()>),
    Pause(SyncSender<()>),
    /// End a barrier. A lazy save no newer than `discard_through` was made
    /// during a barrier that held and is discarded; 0 keeps every one.
    Resume {
        discard_through: u64,
    },
    /// The config a reload adopted, with the text it was read from: the base
    /// every later save is a three-way patch against.
    SetBase(Box<Config>),
    /// Run a write once every save made before it is written, so a writer of
    /// the file need not wait on the disk itself, and answer with its result.
    /// A lazy save made after it is queued is written only once it ends.
    Run(QueuedWrite),
    /// Stop the writer even while paused: a `QuiesceGuard` holds a sender clone,
    /// so the channel can stay connected.
    Shutdown,
}

/// How far the writer got with one eager save.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Stage {
    Queued,
    Started,
    /// Its caller gave up on it before the writer started it: it is never written.
    Withdrawn,
    Answered,
}

/// Where one eager save stands, shared by its caller and the writer. Each moves
/// it only under the lock, so a caller that stops waiting and the writer agree on its fate.
#[derive(Debug)]
struct TicketState {
    stage: Stage,
    /// The caller stopped waiting, so memory did not take this save.
    detached: bool,
}

type Ticket = Arc<Mutex<TicketState>>;

fn new_ticket() -> Ticket {
    Arc::new(Mutex::new(TicketState {
        stage: Stage::Queued,
        detached: false,
    }))
}

fn lock_ticket(ticket: &Ticket) -> MutexGuard<'_, TicketState> {
    ticket.lock().unwrap_or_else(PoisonError::into_inner)
}

/// Why an eager save did not answer that it was saved.
#[derive(Debug)]
pub enum EagerSaveError {
    /// Nothing from this save reached `config.toml`, nor will: why, as a clause.
    NotSaved(String),
    /// The writer had not finished it when the wait ran out; it ends on its own.
    StillWriting(PendingConfigSave),
}

/// An eager save the writer had not finished when its caller stopped waiting,
/// whether it was queued behind another write or being written.
#[derive(Debug)]
pub struct PendingConfigSave {
    reply: Receiver<Result<(), String>>,
    ticket: Ticket,
    limit: Duration,
}

/// A followed save the writer was still writing when its limit ran out.
#[derive(Debug)]
pub struct StalledConfigSave {
    reply: Receiver<Result<(), String>>,
}

impl PendingConfigSave {
    /// How long [`Self::wait_within_limit`] waits.
    pub fn limit(&self) -> Duration {
        self.limit
    }

    /// Block, on a worker thread and never the engine's, until the writer ends the
    /// save or its limit runs out. A save still queued then is withdrawn and never
    /// written; one being written is handed back as stalled.
    ///
    /// # Errors
    ///
    /// [`StalledConfigSave`] when the writer was still writing it at the limit.
    pub fn wait_within_limit(self) -> Result<Result<(), String>, StalledConfigSave> {
        match self.reply.recv_timeout(self.limit) {
            Ok(result) => Ok(result),
            Err(RecvTimeoutError::Disconnected) => Ok(Err(WRITER_DIED.into())),
            Err(RecvTimeoutError::Timeout) => {
                let mut state = lock_ticket(&self.ticket);
                match state.stage {
                    Stage::Queued => {
                        state.stage = Stage::Withdrawn;
                        Ok(Err(format!(
                            "config.toml stayed busy with earlier writes for {} seconds, so dux \
                             withdrew this change before writing it",
                            self.limit.as_secs()
                        )))
                    }
                    Stage::Started => {
                        drop(state);
                        Err(StalledConfigSave { reply: self.reply })
                    }
                    Stage::Answered | Stage::Withdrawn => Ok(self
                        .reply
                        .try_recv()
                        .unwrap_or_else(|_| Err(WRITER_DIED.into()))),
                }
            }
        }
    }

    /// Block until the writer ends the save, however long that takes.
    ///
    /// # Errors
    ///
    /// The write's own failure, or the writer thread ending without an answer.
    pub fn wait(self) -> Result<(), String> {
        StalledConfigSave { reply: self.reply }.wait()
    }
}

impl StalledConfigSave {
    /// Block until the writer ends the save, for a worker thread.
    ///
    /// # Errors
    ///
    /// The write's own failure, or the writer thread ending without an answer.
    pub fn wait(self) -> Result<(), String> {
        self.reply
            .recv()
            .unwrap_or_else(|_| Err(WRITER_DIED.into()))
    }
}

fn nanos(wait: Duration) -> u64 {
    u64::try_from(wait.as_nanos()).unwrap_or(u64::MAX)
}

const WRITER_DIED: &str = "the config writer thread ended before it answered";

/// Why a followed save behind a newer write is not written: its older snapshot would undo it.
const OLDER_THAN_WRITTEN: &str = "a newer change to config.toml was written before dux reached \
     this one, and writing it after that would undo the newer change, so dux did not write it";

/// The process's one ordered, off-thread config writer: each save is an atomic three-way patch
/// against the text dux last read.
#[derive(Debug)]
pub struct ConfigWriteQueue {
    tx: Sender<WriteMsg>,
    writer: Option<JoinHandle<()>>,
    lazy: Arc<LazySlot>,
    last_written: LastWritten,
    /// How long an eager save waits for the writer, in nanoseconds.
    eager_wait: AtomicU64,
    late_limit: Duration,
}

/// The order of every save plus the newest lazy save not yet taken, so a stalled
/// writer holds one config. A save is numbered and sent under the one lock.
#[derive(Debug, Default)]
struct LazySlot {
    state: Mutex<SlotState>,
}

#[derive(Debug, Default)]
struct SlotState {
    /// The place of the newest save, eager ones included, counted from 1.
    seq: u64,
    latest: Option<(u64, Config)>,
    /// Writes queued and not yet run. While any is, a save in the slot was made
    /// after one of them, so the writer leaves it there until they have run.
    queued_writes: usize,
}

impl LazySlot {
    fn lock(&self) -> MutexGuard<'_, SlotState> {
        self.state.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Keep `config` as the newest lazy save, notifying the writer only when the
    /// slot was empty: an earlier notice is still waiting.
    fn save_lazy(&self, tx: &Sender<WriteMsg>, config: Config) {
        let mut state = self.lock();
        state.seq += 1;
        let seq = state.seq;
        if state.latest.replace((seq, config)).is_none() {
            let _ = tx.send(WriteMsg::Lazy);
        }
    }

    /// Send an eager save in its place in the order. `false` when the
    /// writer is gone.
    fn send_eager(
        &self,
        tx: &Sender<WriteMsg>,
        config: Config,
        provider_renames: Vec<(String, String)>,
        reply: SyncSender<Result<(), String>>,
        ticket: Ticket,
    ) -> bool {
        let mut state = self.lock();
        state.seq += 1;
        let seq = state.seq;
        tx.send(WriteMsg::Eager {
            seq,
            config: Box::new(config),
            provider_renames,
            reply,
            ticket,
        })
        .is_ok()
    }

    /// Queue `write` with the lazy save waiting now, which was asked for before
    /// it; a save made later waits in the slot until the write has run. `false`
    /// when the writer is gone.
    fn send_run(
        &self,
        tx: &Sender<WriteMsg>,
        write: Box<dyn FnOnce() -> anyhow::Result<()> + Send>,
        reply: SyncSender<anyhow::Result<()>>,
    ) -> bool {
        let mut state = self.lock();
        let before = state.latest.take().map(Box::new);
        let sent = tx.send(WriteMsg::Run((write, reply, before))).is_ok();
        if sent {
            state.queued_writes += 1;
        }
        sent
    }

    /// A queued write has run.
    fn run_done(&self) {
        let mut state = self.lock();
        state.queued_writes = state.queued_writes.saturating_sub(1);
    }

    /// The place of the newest save made so far.
    fn newest(&self) -> u64 {
        self.lock().seq
    }

    /// Take the newest lazy save, unless a queued write it was made after has
    /// not run yet.
    fn take_when_no_write_queued(&self) -> Option<(u64, Config)> {
        let mut state = self.lock();
        if state.queued_writes > 0 {
            return None;
        }
        state.latest.take()
    }

    fn take(&self) -> Option<(u64, Config)> {
        self.lock().latest.take()
    }

    /// Drop the slot's save if it is no newer than `seq` (a stale snapshot from a
    /// held barrier); judged under one lock so a save made as the barrier ends is kept.
    fn discard_through(&self, seq: u64) {
        let mut state = self.lock();
        if state.latest.as_ref().is_some_and(|(made, _)| *made <= seq) {
            state.latest = None;
        }
    }
}

/// The base after the writer's latest successful write, and a count of writes
/// so a caller can tell whether one happened since it last looked.
type LastWritten = Arc<std::sync::Mutex<(u64, Option<crate::config::SourceText>)>>;

/// Holds a reload/recover barrier open: the writer is paused while the guard
/// lives and resumed when it drops. Owns a sender clone rather than a borrow.
#[derive(Debug)]
pub struct QuiesceGuard {
    tx: Sender<WriteMsg>,
    lazy: Arc<LazySlot>,
    /// `true` when the writer acknowledged `Pause`; `false` on timeout or a dead writer.
    acknowledged: bool,
}

impl QuiesceGuard {
    /// Whether the writer acknowledged the pause in time. When `false` the barrier
    /// does not hold and a direct config write can race the writer, so callers abort it.
    pub(crate) fn is_acknowledged(&self) -> bool {
        self.acknowledged
    }
}

impl Drop for QuiesceGuard {
    fn drop(&mut self) {
        // Resumes even when not acknowledged: a slow writer still processes the Pause and
        // would block forever. A barrier that never held had no reload, so it discards nothing.
        let discard_through = if self.acknowledged {
            self.lazy.newest()
        } else {
            0
        };
        let _ = self.tx.send(WriteMsg::Resume { discard_through });
    }
}

impl ConfigWriteQueue {
    /// A queue whose failures are only logged, for tests and callers with no engine
    /// behind them. It has no base until [`Self::set_base`] gives it one, so its
    /// saves are the full patch.
    pub fn new(config_path: PathBuf) -> Self {
        Self::build(config_path, None, None)
    }

    /// A queue whose base is `loaded`'s own text ([`Config::source_text`]), never a
    /// fresh read, so a write landing between the load and this call is not taken
    /// for what dux read.
    pub fn with_base(config_path: PathBuf, loaded: &Config) -> Self {
        Self::build(config_path, None, base_of_loaded(loaded))
    }

    /// A queue that reports a failed deferred write on the engine's worker lane, so
    /// either surface can say the preference was not saved. Its base is as for
    /// [`Self::with_base`].
    pub fn with_status_lane(
        config_path: PathBuf,
        status_lane: Sender<WorkerEvent>,
        loaded: &Config,
    ) -> Self {
        Self::build(config_path, Some(status_lane), base_of_loaded(loaded))
    }

    fn build(
        config_path: PathBuf,
        status_lane: Option<Sender<WorkerEvent>>,
        base: Option<Base>,
    ) -> Self {
        let (tx, rx) = mpsc::channel();
        let lazy: Arc<LazySlot> = Arc::default();
        let last_written: LastWritten = Arc::default();
        let writer = thread::Builder::new()
            .name("config-writer".into())
            .spawn({
                let lazy = Arc::clone(&lazy);
                let last_written = std::sync::Arc::clone(&last_written);
                move || {
                    writer_loop(
                        rx,
                        &config_path,
                        base,
                        &lazy,
                        status_lane.as_ref(),
                        last_written,
                    );
                }
            })
            .expect("spawn config-writer thread");
        ConfigWriteQueue {
            tx,
            writer: Some(writer),
            lazy,
            last_written,
            eager_wait: AtomicU64::new(nanos(EAGER_TIMEOUT)),
            late_limit: LATE_SAVE_LIMIT,
        }
    }

    /// The count of writes made and the base after the latest successful one, as a
    /// [`crate::config::SourceText`]; a failed save changes neither.
    pub(crate) fn last_written(&self) -> (u64, Option<crate::config::SourceText>) {
        self.last_written
            .lock()
            .map_or((0, None), |guard| guard.clone())
    }

    /// Deferred, coalesced, fire-and-forget. A dead writer is surfaced lazily via
    /// the next eager/flush; lazy itself never blocks.
    pub fn save_lazy(&self, config: Config) {
        self.lazy.save_lazy(&self.tx, config);
    }

    /// Awaited write: blocks for the result up to the eager wait. Past it, a save the
    /// writer has not started is withdrawn, and one it is writing is handed back to follow.
    ///
    /// # Errors
    ///
    /// [`EagerSaveError::NotSaved`] when the writer is gone, the save failed or was
    /// withdrawn; [`EagerSaveError::StillWriting`] when it is being written still.
    pub fn save_eager(&self, config: Config) -> Result<(), EagerSaveError> {
        self.save_eager_renaming_providers(config, Vec::new())
    }

    /// [`Self::save_eager`] for a save that renames providers, old name to
    /// new: each renamed provider's section keeps its comments, its keys
    /// added by hand and its place in the file, under the new name.
    ///
    /// # Errors
    ///
    /// As [`Self::save_eager`].
    pub fn save_eager_renaming_providers(
        &self,
        config: Config,
        provider_renames: Vec<(String, String)>,
    ) -> Result<(), EagerSaveError> {
        let (reply, rx) = mpsc::sync_channel(1);
        let ticket = new_ticket();
        if !self.lazy.send_eager(
            &self.tx,
            config,
            provider_renames,
            reply,
            Arc::clone(&ticket),
        ) {
            return Err(EagerSaveError::NotSaved(
                "config writer thread is gone; config was not saved".into(),
            ));
        }
        let died =
            || EagerSaveError::NotSaved("config writer thread died; config was not saved".into());
        match rx.recv_timeout(Duration::from_nanos(
            self.eager_wait.load(Ordering::Relaxed),
        )) {
            Ok(res) => res.map_err(EagerSaveError::NotSaved),
            Err(RecvTimeoutError::Disconnected) => Err(died()),
            Err(RecvTimeoutError::Timeout) => {
                let mut state = lock_ticket(&ticket);
                match state.stage {
                    // A queued save is followed too: the write ahead of it may end in time
                    // for it to land, and only the writer can tell.
                    Stage::Queued | Stage::Started => {
                        state.detached = true;
                        drop(state);
                        Err(EagerSaveError::StillWriting(PendingConfigSave {
                            reply: rx,
                            ticket,
                            limit: self.late_limit,
                        }))
                    }
                    // Answered between the timeout and the lock: the reply is waiting.
                    _ => rx
                        .try_recv()
                        .map_or_else(|_| Err(died()), |res| res.map_err(EagerSaveError::NotSaved)),
                }
            }
        }
    }

    /// Make the config a reload adopted the writer's base (its own
    /// [`Config::source_text`]), so a key someone else set or deleted on disk is
    /// not undone. Ordered with the saves on the same channel.
    pub(crate) fn set_base(&self, config: Config) {
        let _ = self.tx.send(WriteMsg::SetBase(Box::new(config)));
    }

    /// Run `write` on the writer thread, once every save queued before it is
    /// written and under the file's lock, and answer with its result: a writer of
    /// the file that must not wait on the disk itself queues its write here and
    /// takes the answered receiver off its own thread.
    ///
    /// `None` when the writer thread is gone, so nothing will run.
    pub fn run_after_pending_saves(
        &self,
        write: impl FnOnce() -> anyhow::Result<()> + Send + 'static,
    ) -> Option<Receiver<anyhow::Result<()>>> {
        let (reply, rx) = mpsc::sync_channel(1);
        self.lazy
            .send_run(&self.tx, Box::new(write), reply)
            .then_some(rx)
    }

    /// Exit-time drain: write any pending lazy, bounded by a timeout.
    pub fn flush(&self) {
        let (ack, rx) = mpsc::sync_channel(0);
        if self.tx.send(WriteMsg::Flush(ack)).is_ok() {
            match rx.recv_timeout(FLUSH_TIMEOUT) {
                Ok(()) => {}
                Err(RecvTimeoutError::Timeout) => crate::logger::error(
                    "config flush timed out (disk may be stalled); a pending write may be lost",
                ),
                Err(RecvTimeoutError::Disconnected) => crate::logger::error(
                    "config writer thread died before flush; a pending write may be lost",
                ),
            }
        }
    }

    /// Begin a reload/recover barrier: drain pending saves and pause the writer until
    /// the returned guard drops. The caller makes its direct write while holding it.
    ///
    /// Callers check [`QuiesceGuard::is_acknowledged`] first and abort the write when
    /// it is `false`.
    pub fn quiesce(&self) -> QuiesceGuard {
        let (ack, rx) = mpsc::sync_channel(0);
        let acknowledged = if self.tx.send(WriteMsg::Pause(ack)).is_ok() {
            match rx.recv_timeout(FLUSH_TIMEOUT) {
                Ok(()) => true,
                Err(RecvTimeoutError::Timeout) => {
                    crate::logger::error(
                        "config writer did not acknowledge pause within timeout; direct write aborted to avoid racing the stalled writer",
                    );
                    false
                }
                Err(RecvTimeoutError::Disconnected) => {
                    crate::logger::error(
                        "config writer thread is gone; direct write aborted (no active write barrier)",
                    );
                    false
                }
            }
        } else {
            crate::logger::error(
                "config writer thread is gone; direct write aborted (no active write barrier)",
            );
            false
        };
        QuiesceGuard {
            tx: self.tx.clone(),
            lazy: Arc::clone(&self.lazy),
            acknowledged,
        }
    }

    /// Test-only: a queue whose writer thread has already exited, so `save_eager`
    /// deterministically hits the dead-writer path.
    #[cfg(any(test, feature = "test-support"))]
    pub fn with_dead_writer() -> Self {
        let (tx, rx) = mpsc::channel::<WriteMsg>();
        drop(rx);
        ConfigWriteQueue {
            tx,
            writer: None,
            lazy: Arc::default(),
            last_written: Arc::default(),
            eager_wait: AtomicU64::new(nanos(EAGER_TIMEOUT)),
            late_limit: LATE_SAVE_LIMIT,
        }
    }

    /// Test-only: how long an eager save waits before it is followed.
    #[cfg(any(test, feature = "test-support"))]
    pub fn set_eager_wait(&self, wait: Duration) {
        self.eager_wait.store(nanos(wait), Ordering::Relaxed);
    }

    /// Test-only: how long a followed save may wait before it is withdrawn or stalled.
    #[cfg(any(test, feature = "test-support"))]
    pub fn set_late_limit(&mut self, limit: Duration) {
        self.late_limit = limit;
    }
}

impl Drop for ConfigWriteQueue {
    fn drop(&mut self) {
        // Runs at real exit only: the in-process TUI-to-web flip moves the engine, and
        // the queue keeps running. Saves made inside an open barrier were discarded as stale.
        self.flush();

        // A live `QuiesceGuard` holds a sender clone, so dropping `tx` would not disconnect
        // the channel; a paused writer obeys `Shutdown` whatever order the drops come in.
        let _ = self.tx.send(WriteMsg::Shutdown);

        // Joined on a helper thread so a writer stuck in a stalled disk write cannot hang
        // exit; past FLUSH_TIMEOUT both threads are abandoned, safe as the process exits.
        if let Some(handle) = self.writer.take() {
            let (done_tx, done_rx) = mpsc::sync_channel::<()>(0);
            thread::spawn(move || {
                let _ = handle.join();
                let _ = done_tx.send(());
            });
            match done_rx.recv_timeout(FLUSH_TIMEOUT) {
                Ok(()) => {}
                Err(_) => {
                    crate::logger::error(
                        "config writer did not exit within timeout on shutdown; abandoning the thread (a pending write may be lost)",
                    );
                }
            }
        }
    }
}

fn writer_loop(
    rx: Receiver<WriteMsg>,
    path: &std::path::Path,
    base: Option<Base>,
    lazy: &LazySlot,
    status_lane: Option<&Sender<WorkerEvent>>,
    last_written: LastWritten,
) {
    // Note: under panic = "abort" this guard is inert (the process aborts); it is active under the default unwind strategy.
    if let Err(panic) = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        writer_loop_inner(rx, path, base, lazy, status_lane, last_written);
    })) {
        let msg = panic
            .downcast_ref::<&str>()
            .map(|s| (*s).to_string())
            .or_else(|| panic.downcast_ref::<String>().cloned())
            .unwrap_or_else(|| "unknown panic".to_string());
        crate::logger::error(&format!("config-writer thread panicked: {msg}"));
        // Emptied so the next lazy save reaches the (failing) send rather than
        // waiting on a notice nobody will read.
        let _ = lazy.take();
    }
}

struct WriterDisconnected;

enum WriterControl {
    Continue,
    Stop,
}

#[expect(
    clippy::needless_pass_by_value,
    reason = "the loop owns the receiver so a panic drops it while unwinding, before writer_loop resets the in-flight counter, and every later send fails"
)]
fn writer_loop_inner(
    rx: Receiver<WriteMsg>,
    path: &std::path::Path,
    base: Option<Base>,
    lazy: &LazySlot,
    status_lane: Option<&Sender<WorkerEvent>>,
    last_written: LastWritten,
) {
    let mut state = WriterState {
        base,
        pending: None,
        written_seq: 0,
        deadline: None,
        last_written,
    };

    loop {
        let input = receive_writer_input(&rx, state.deadline);
        if matches!(
            handle_writer_input(input, &rx, path, lazy, &mut state, status_lane),
            WriterControl::Stop
        ) {
            break;
        }
    }
}

fn receive_writer_input(
    rx: &Receiver<WriteMsg>,
    deadline: Option<Instant>,
) -> Result<Option<WriteMsg>, WriterDisconnected> {
    match deadline {
        // A deadline that has passed is kept before anything else is read, so
        // a steady stream of messages cannot hold a pending save back.
        Some(deadline) if Instant::now() >= deadline => Ok(None),
        Some(deadline) => {
            let wait = deadline.saturating_duration_since(Instant::now());
            match rx.recv_timeout(wait) {
                Ok(message) => Ok(Some(message)),
                Err(RecvTimeoutError::Timeout) => Ok(None),
                Err(RecvTimeoutError::Disconnected) => Err(WriterDisconnected),
            }
        }
        None => match rx.recv() {
            Ok(message) => Ok(Some(message)),
            Err(_) => Err(WriterDisconnected),
        },
    }
}

/// The base every save is a three-way patch against (see [`SaveBase`]): the
/// config the file last agreed with and the file text seen since the last read.
struct Base {
    config: Config,
    seen: String,
}

impl Base {
    fn as_save_base(&self) -> SaveBase<'_> {
        SaveBase {
            config: &self.config,
            seen: Some(&self.seen),
        }
    }

    /// After writing `config` as `written`.
    fn after_write(&self, config: Config, written: &str) -> Base {
        Base {
            seen: union_seen(Some(&self.seen), written, &config.projects),
            config,
        }
    }
}

/// The base for a file just read: its config as loaded, corrections included so
/// a correction is never a change dux made, and the keys it expressed
/// (`seen_of_read`).
fn base_read_from(text: &str) -> Option<Base> {
    let config = crate::config::config_from_text_as_loaded(text).ok()?;
    Some(Base {
        seen: crate::config_write::seen_of_read(text, &config.projects),
        config,
    })
}

/// The base a config's own text gives: the text as parsed for a config read from it,
/// the config itself for one dux wrote (a re-parse could fold in another writer's change).
fn base_from_source(config: &Config) -> Option<Base> {
    let text = config.source_text.as_str()?;
    if let Some(written) = config.source_text.written_base() {
        return Some(Base {
            config: written.clone(),
            seen: text.to_string(),
        });
    }
    let mut base = base_read_from(text)?;
    adopt_minted_ids(&mut base, config);
    Some(base)
}

/// Gives the base `config`'s ids for the entries the text writes without one, which
/// are minted afresh on every read; only when both list the same paths in the same order.
fn adopt_minted_ids(base: &mut Base, config: &Config) {
    let same_entries = base.config.projects.len() == config.projects.len()
        && base
            .config
            .projects
            .iter()
            .zip(&config.projects)
            .all(|(a, b)| a.path == b.path);
    if !same_entries {
        return;
    }
    let Ok(seen) = base.seen.parse::<toml_edit::DocumentMut>() else {
        return;
    };
    let Some(entries) = seen
        .get("projects")
        .and_then(|item| item.as_array_of_tables())
    else {
        return;
    };
    if entries.len() != base.config.projects.len() {
        return;
    }
    for ((project, theirs), entry) in base
        .config
        .projects
        .iter_mut()
        .zip(&config.projects)
        .zip(entries.iter())
    {
        if !entry.contains_key("id") {
            project.id.clone_from(&theirs.id);
        }
    }
}

/// The first base: the loaded config's own text, or no base at all for a
/// config read from no file (its saves are then the full patch).
fn base_of_loaded(loaded: &Config) -> Option<Base> {
    // Read from no file, the config is still what memory started with: only later changes
    // are dux's, and with nothing seen a setting the file lacks is filled in.
    base_from_source(loaded).or_else(|| {
        Some(Base {
            config: loaded.clone(),
            seen: String::new(),
        })
    })
}

/// The base for a config a reload adopted: the text it was read from, or,
/// for a config read from no file, that config and the file as it is now.
fn base_adopted(path: &std::path::Path, config: Config) -> Base {
    if let Some(base) = base_from_source(&config) {
        return base;
    }
    let text = std::fs::read_to_string(path).unwrap_or_default();
    Base {
        seen: crate::config_write::seen_of_read(&text, &config.projects),
        config,
    }
}

/// What the writer thread carries between messages: the base its three-way
/// saves patch against, and the coalesced lazy save waiting for its deadline.
struct WriterState {
    base: Option<Base>,
    /// The coalesced lazy save, with its place among every save.
    pending: Option<(u64, Config)>,
    /// The place of the newest save written, lazy or eager: nothing older
    /// is ever written over it.
    written_seq: u64,
    deadline: Option<Instant>,
    last_written: LastWritten,
}

impl WriterState {
    /// Take the slot's lazy save as the pending one, unless something newer
    /// is pending or already written, or a queued write it was made after has
    /// not run yet.
    fn take_lazy(&mut self, lazy: &LazySlot) {
        if let Some((seq, config)) = lazy.take_when_no_write_queued() {
            self.keep_pending(seq, config);
        }
    }

    /// Make a lazy save the pending one, unless something newer is pending or
    /// already written.
    fn keep_pending(&mut self, seq: u64, config: Config) {
        let newer = seq > self.written_seq
            && self
                .pending
                .as_ref()
                .is_none_or(|(pending, _)| seq > *pending);
        if newer {
            self.pending = Some((seq, config));
            if self.deadline.is_none() {
                self.deadline = Some(Instant::now() + QUIET_WINDOW);
            }
        }
    }

    /// A save wrote `config` as `written`: the next base, and the text the
    /// engine can ask for.
    fn record_write(&mut self, config: Config, written: &str) {
        let base = written_base(self.base.as_ref(), config, written);
        if let Ok(mut last) = self.last_written.lock() {
            *last = (
                last.0 + 1,
                Some(crate::config::SourceText::written(
                    &base.seen,
                    base.config.clone(),
                )),
            );
        }
        self.base = Some(base);
    }

    /// A save memory never took wrote `written`: the base keeps the config memory
    /// has and learns only the keys the file now expresses.
    fn record_unadopted_write(&mut self, written: &str) {
        let Some(base) = self.base.take() else {
            return;
        };
        let kept = Base {
            seen: union_seen(Some(&base.seen), written, &base.config.projects),
            config: base.config,
        };
        if let Ok(mut last) = self.last_written.lock() {
            *last = (
                last.0 + 1,
                Some(crate::config::SourceText::written(
                    &kept.seen,
                    kept.config.clone(),
                )),
            );
        }
        self.base = Some(kept);
    }
}

fn handle_writer_input(
    input: Result<Option<WriteMsg>, WriterDisconnected>,
    rx: &Receiver<WriteMsg>,
    path: &std::path::Path,
    lazy: &LazySlot,
    state: &mut WriterState,
    status_lane: Option<&Sender<WorkerEvent>>,
) -> WriterControl {
    match input {
        Ok(None) => flush_pending(path, state, status_lane),
        Err(WriterDisconnected) => return WriterControl::Stop,
        Ok(Some(WriteMsg::Lazy)) => state.take_lazy(lazy),
        Ok(Some(WriteMsg::Eager {
            seq,
            config,
            provider_renames,
            reply,
            ticket,
        })) => {
            {
                let mut started = lock_ticket(&ticket);
                if started.stage == Stage::Withdrawn {
                    return WriterControl::Continue;
                }
                started.stage = Stage::Started;
            }
            // A lazy save newer than this one stays pending: it was taken
            // from the slot ahead of this eager message, after being made.
            if state
                .pending
                .as_ref()
                .is_some_and(|(pending, _)| *pending < seq)
            {
                state.pending = None;
                state.deadline = None;
            }
            // A newer save is already on disk; this older snapshot would undo it. Memory
            // took a save its caller waited for, so the newer one holds it; not a detached one.
            if seq < state.written_seq {
                let mut fate = lock_ticket(&ticket);
                let result = if fate.detached {
                    Err(OLDER_THAN_WRITTEN.to_string())
                } else {
                    Ok(())
                };
                let _ = reply.send(result);
                fate.stage = Stage::Answered;
                return WriterControl::Continue;
            }
            let result = save_against_base(
                path,
                state.base.as_ref(),
                &config,
                &provider_renames,
                Durability::Fsync,
            )
            .map_err(|e| format!("{e:#}"));
            // Held until the answer is sent, so a caller timing out now sees it.
            let mut fate = lock_ticket(&ticket);
            match &result {
                // Memory did not take a save its caller stopped waiting for, so the base
                // stays what memory has: later saves then leave its keys as written.
                Ok(text) if fate.detached => {
                    state.record_unadopted_write(text);
                    state.written_seq = seq;
                }
                Ok(text) => {
                    state.record_write(*config, text);
                    state.written_seq = seq;
                }
                Err(error) => crate::logger::error(&format!("eager config write failed: {error}")),
            }
            let _ = reply.send(result.map(|_| ()));
            fate.stage = Stage::Answered;
        }
        // These write every lazy save made before them, so each takes the slot itself: its
        // notice may still be on its way, or may have come for an older save.
        Ok(Some(WriteMsg::Flush(ack))) => {
            state.take_lazy(lazy);
            flush_pending(path, state, status_lane);
            let _ = ack.send(());
        }
        Ok(Some(WriteMsg::Pause(ack))) => {
            state.take_lazy(lazy);
            flush_pending(path, state, status_lane);
            let _ = ack.send(());
            debug_assert!(state.pending.is_none());
            return resume_after_barrier(rx, path, lazy, state, status_lane);
        }
        Ok(Some(WriteMsg::Resume { .. })) => {}
        Ok(Some(WriteMsg::SetBase(config))) => adopt_base(path, &mut state.base, *config),
        Ok(Some(WriteMsg::Run(queued))) => run_queued(path, lazy, state, status_lane, queued, 0),
        Ok(Some(WriteMsg::Shutdown)) => {
            state.take_lazy(lazy);
            flush_pending(path, state, status_lane);
            return WriterControl::Stop;
        }
    }
    WriterControl::Continue
}

/// Answer an eager save that wrote nothing, marking it answered under its lock.
fn answer(ticket: &Ticket, reply: &SyncSender<Result<(), String>>, result: Result<(), String>) {
    let mut fate = lock_ticket(ticket);
    let _ = reply.send(result);
    fate.stage = Stage::Answered;
}

/// Move the writer's base to the config a reload adopted. What the reload read is
/// added to what has been seen, never replacing it, so a setting the user deleted
/// by hand stays deleted.
fn adopt_base(path: &std::path::Path, base: &mut Option<Base>, config: Config) {
    let mut adopted = base_adopted(path, config);
    if let Some(old) = base.take() {
        adopted.seen = crate::config_write::union_seen(
            Some(&old.seen),
            &adopted.seen,
            &adopted.config.projects,
        );
    }
    *base = Some(adopted);
}

/// Run a queued write once the lazy save that was waiting when it was queued is
/// written, unless that save is no newer than `discard_through`; then take a
/// save made after it.
fn run_queued(
    path: &std::path::Path,
    lazy: &LazySlot,
    state: &mut WriterState,
    status_lane: Option<&Sender<WorkerEvent>>,
    (write, reply, before): QueuedWrite,
    discard_through: u64,
) {
    if let Some(before) = before.filter(|before| before.0 > discard_through) {
        let (seq, config) = *before;
        state.keep_pending(seq, config);
    }
    flush_pending(path, state, status_lane);
    let _ = reply.send(write());
    lazy.run_done();
    state.take_lazy(lazy);
}

/// End a barrier: drop the saves made during it, then run each write queued
/// during it.
fn resume_after_barrier(
    rx: &Receiver<WriteMsg>,
    path: &std::path::Path,
    lazy: &LazySlot,
    state: &mut WriterState,
    status_lane: Option<&Sender<WorkerEvent>>,
) -> WriterControl {
    let mut during_pause = Vec::new();
    let Some(discard_through) = run_paused_writer(rx, path, &mut state.base, &mut during_pause)
    else {
        return WriterControl::Stop;
    };
    // A save made during the barrier is a stale snapshot of the config the
    // reload replaced, so it is dropped here, as is one a write queued during
    // the barrier carries.
    lazy.discard_through(discard_through);
    for queued in during_pause {
        run_queued(path, lazy, state, status_lane, queued, discard_through);
    }
    state.take_lazy(lazy);
    flush_pending(path, state, status_lane);
    WriterControl::Continue
}

/// Wait out a barrier, nested ones included. Returns the newest place any `Resume`
/// asked to discard through, or `None` when the writer must stop. Lazy saves stay
/// in their slot meanwhile.
fn run_paused_writer(
    rx: &Receiver<WriteMsg>,
    path: &std::path::Path,
    base: &mut Option<Base>,
    during_pause: &mut Vec<QueuedWrite>,
) -> Option<u64> {
    let mut depth = 1usize;
    let mut discard = 0;
    loop {
        match rx.recv() {
            Ok(WriteMsg::Resume { discard_through }) => {
                discard = discard.max(discard_through);
                depth = depth.saturating_sub(1);
                if depth == 0 {
                    return Some(discard);
                }
            }
            Ok(WriteMsg::Shutdown) | Err(_) => return None,
            Ok(WriteMsg::Lazy) => {}
            Ok(WriteMsg::Eager { reply, ticket, .. }) => {
                if lock_ticket(&ticket).stage != Stage::Withdrawn {
                    answer(
                        &ticket,
                        &reply,
                        Err("config busy (reload in progress); retry".into()),
                    );
                }
            }
            Ok(WriteMsg::Flush(ack)) => {
                let _ = ack.send(());
            }
            Ok(WriteMsg::Pause(ack)) => {
                depth = depth.saturating_add(1);
                let _ = ack.send(());
            }
            Ok(WriteMsg::SetBase(config)) => adopt_base(path, base, *config),
            // The reload holds the file; the write runs once it lets go.
            Ok(WriteMsg::Run(queued)) => during_pause.push(queued),
        }
    }
}

/// One three-way save against the writer's base; the text written comes back
/// to become the next base.
fn save_against_base(
    path: &std::path::Path,
    base: Option<&Base>,
    config: &Config,
    provider_renames: &[(String, String)],
    durability: Durability,
) -> anyhow::Result<String> {
    save_config_three_way_renaming(
        path,
        base.map(Base::as_save_base),
        config,
        provider_renames,
        durability,
    )
}

/// The base after a save wrote `config` as `written`.
fn written_base(base: Option<&Base>, mut config: Config, written: &str) -> Base {
    // The base keeps the config, not the text it came from.
    config.source_text = crate::config::SourceText::default();
    match base {
        Some(base) => base.after_write(config, written),
        None => Base {
            config,
            seen: written.to_string(),
        },
    }
}

fn flush_pending(
    path: &std::path::Path,
    state: &mut WriterState,
    status_lane: Option<&Sender<WorkerEvent>>,
) {
    state.deadline = None;
    let Some((seq, cfg)) = state.pending.take() else {
        return;
    };
    if seq < state.written_seq {
        return;
    }
    match save_against_base(path, state.base.as_ref(), &cfg, &[], Durability::NoFsync) {
        Ok(text) => {
            state.record_write(cfg, &text);
            state.written_seq = seq;
        }
        Err(e) => {
            crate::logger::error(&format!("lazy config write failed: {e:#}"));
            // Nothing waits on this write, so the failure would show only as the preference
            // reverting at the next start; say so while the user is still here to fix it.
            if let Some(lane) = status_lane {
                let _ = lane.send(WorkerEvent::PollerStatus(
                    crate::config_reload_status::lazy_write_failed(&format!("{e:#}")),
                ));
            }
        }
    }
}

#[cfg(test)]
mod three_way_save_regressions;

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::Config;

    fn read(path: &std::path::Path) -> String {
        std::fs::read_to_string(path).unwrap_or_default()
    }

    /// `dux config set` changes a key on disk, an
    /// unrelated lazy save is still pending in the running dux, the reload's
    /// quiesce flushes it, and the set value must survive into the reload.
    #[test]
    fn a_pending_lazy_save_never_undoes_a_key_set_on_disk() {
        let dir = tempfile::TempDir::new().unwrap();
        let path = dir.path().join("config.toml");
        std::fs::write(&path, "[ui]\nleft_width_pct = 20\ncopy_on_select = true\n").unwrap();
        let loaded = crate::config::load_config_file(&path).unwrap();
        let q = ConfigWriteQueue::with_base(path.clone(), &loaded);

        // `dux config set ui.left_width_pct 33`, from another process.
        let key = crate::config_keys::lookup("ui.left_width_pct").unwrap();
        crate::config_keys::set_plain(&path, &key, "33").unwrap();

        let mut memory = loaded;
        memory.ui.copy_on_select = false;
        q.save_lazy(memory);
        drop(q.quiesce());
        q.flush();

        let after: Config = toml::from_str(&read(&path)).unwrap();
        assert_eq!(after.ui.left_width_pct, 33, "{}", read(&path));
        assert!(!after.ui.copy_on_select);
    }

    /// A value dux corrected at load (an out-of-range font size) is never
    /// written: the writer's base is the config as loaded, which is what
    /// memory started as, so the correction is not a change dux made. The
    /// file keeps what the user wrote, and the load keeps warning about it.
    #[test]
    fn a_load_time_correction_is_never_written() {
        let dir = tempfile::TempDir::new().unwrap();
        let path = dir.path().join("config.toml");
        std::fs::write(
            &path,
            "[ui]\nterminal_font_size = 500\ncopy_on_select = true\n",
        )
        .unwrap();
        let mut memory = crate::config::load_config_file(&path).expect("load");
        let q = ConfigWriteQueue::with_base(path.clone(), &memory);
        assert_ne!(memory.ui.terminal_font_size, 500, "corrected in memory");
        memory.ui.copy_on_select = false;
        q.save_eager(memory).unwrap();
        let after = read(&path);
        assert!(after.contains("terminal_font_size = 500"), "{after}");
        assert!(after.contains("copy_on_select = false"), "{after}");
    }

    /// A reload's new base is the corrected config of the text it read: a
    /// correction the reloaded file needs is not written by the next save
    /// either, and a hand fix after the reload survives it.
    #[test]
    fn a_reloads_base_is_the_corrected_config_of_what_it_read() {
        let dir = tempfile::TempDir::new().unwrap();
        let path = dir.path().join("config.toml");
        std::fs::write(&path, "[ui]\ncopy_on_select = true\n").unwrap();
        let memory = crate::config::load_config_file(&path).expect("load");
        let q = ConfigWriteQueue::with_base(path.clone(), &memory);
        std::fs::write(
            &path,
            "[server]\ntailscale = \"maybe\"\n\n[ui]\ncopy_on_select = true\n",
        )
        .unwrap();
        let mut reloaded = crate::config::load_config_file(&path).expect("reload");
        assert_eq!(reloaded.server.tailscale, "auto");
        q.set_base(reloaded.clone());
        std::fs::write(
            &path,
            "[server]\ntailscale = \"no\"\n\n[ui]\ncopy_on_select = true\n",
        )
        .unwrap();
        reloaded.ui.copy_on_select = false;
        q.save_eager(reloaded).unwrap();
        let after: Config = toml::from_str(&read(&path)).unwrap();
        assert_eq!(after.server.tailscale, "no", "{}", read(&path));
        assert!(!after.ui.copy_on_select);
    }

    /// The lazy save a reload signal flushes carries memory's corrected
    /// value, which is never written over a value `dux config set` has just
    /// stored in the file.
    #[test]
    fn a_flushed_lazy_save_never_writes_a_correction_over_a_set() {
        let dir = tempfile::TempDir::new().unwrap();
        let path = dir.path().join("config.toml");
        std::fs::write(
            &path,
            "[ui]\nterminal_font_size = 500\ncopy_on_select = true\n",
        )
        .unwrap();
        let mut memory = crate::config::load_config_file(&path).expect("load");
        let q = ConfigWriteQueue::with_base(path.clone(), &memory);
        crate::config_keys::set_plain(
            &path,
            &crate::config_keys::lookup("ui.terminal_font_size").unwrap(),
            "20",
        )
        .expect("set");
        memory.ui.copy_on_select = false;
        q.save_lazy(memory);
        q.flush();
        let after: Config = toml::from_str(&read(&path)).unwrap();
        assert_eq!(after.ui.terminal_font_size, 20, "{}", read(&path));
        assert!(!after.ui.copy_on_select);
    }

    fn loaded(path: &std::path::Path) -> Config {
        crate::config::load_config_file(path).expect("load")
    }

    /// A hand deletion stays deleted across any number of saves, not only
    /// the first one after it.
    #[test]
    fn a_hand_deletion_survives_two_saves() {
        let dir = tempfile::TempDir::new().unwrap();
        let path = dir.path().join("config.toml");
        std::fs::write(&path, "[ui]\nleft_width_pct = 20\ncopy_on_select = true\n").unwrap();
        let mut memory = loaded(&path);
        let q = ConfigWriteQueue::with_base(path.clone(), &memory);
        std::fs::write(&path, "[ui]\ncopy_on_select = true\n").unwrap();
        memory.ui.copy_on_select = false;
        q.save_eager(memory.clone()).unwrap();
        memory.ui.right_width_pct = 30;
        q.save_eager(memory).unwrap();
        let after = read(&path);
        assert!(!after.contains("left_width_pct"), "{after}");
        assert!(after.contains("right_width_pct = 30"), "{after}");
    }

    /// Changing in dux a setting that was deleted from the file by hand
    /// writes it again: memory's own change wins over the deletion.
    #[test]
    fn a_change_in_memory_beats_a_hand_deletion_of_the_same_key() {
        let dir = tempfile::TempDir::new().unwrap();
        let path = dir.path().join("config.toml");
        std::fs::write(&path, "[ui]\nleft_width_pct = 20\n").unwrap();
        let mut memory = loaded(&path);
        let q = ConfigWriteQueue::with_base(path.clone(), &memory);
        std::fs::write(&path, "[ui]\n").unwrap();
        memory.ui.left_width_pct = 25;
        q.save_eager(memory.clone()).unwrap();
        memory.ui.copy_on_select = !memory.ui.copy_on_select;
        q.save_eager(memory).unwrap();
        assert!(
            read(&path).contains("left_width_pct = 25"),
            "{}",
            read(&path)
        );
    }

    /// Inside a project entry too: a field deleted by hand stays deleted
    /// across saves.
    #[test]
    fn a_field_deleted_from_a_project_by_hand_survives_two_saves() {
        let dir = tempfile::TempDir::new().unwrap();
        let path = dir.path().join("config.toml");
        std::fs::write(
            &path,
            "[[projects]]\nid = \"p\"\npath = \"/tmp/p\"\nstartup_command = \"make\"\n",
        )
        .unwrap();
        let mut memory = loaded(&path);
        let q = ConfigWriteQueue::with_base(path.clone(), &memory);
        std::fs::write(&path, "[[projects]]\nid = \"p\"\npath = \"/tmp/p\"\n").unwrap();
        memory.ui.copy_on_select = !memory.ui.copy_on_select;
        q.save_eager(memory.clone()).unwrap();
        memory.ui.right_width_pct = 31;
        q.save_eager(memory).unwrap();
        let after = read(&path);
        assert!(!after.contains("startup_command = \"make\""), "{after}");
        assert_eq!(after.matches("[[projects]]").count(), 1, "{after}");
    }

    /// A project without an id deleted by hand stays deleted, even though
    /// each parse mints it a different id.
    #[test]
    fn an_id_less_project_deleted_by_hand_stays_deleted() {
        let dir = tempfile::TempDir::new().unwrap();
        let path = dir.path().join("config.toml");
        std::fs::write(
            &path,
            "[[projects]]\npath = \"/tmp/p\"\n\n[ui]\nleft_width_pct = 20\n",
        )
        .unwrap();
        let mut memory = loaded(&path);
        let q = ConfigWriteQueue::with_base(path.clone(), &memory);
        std::fs::write(&path, "[ui]\nleft_width_pct = 20\n").unwrap();
        memory.ui.copy_on_select = !memory.ui.copy_on_select;
        q.save_eager(memory.clone()).unwrap();
        memory.ui.right_width_pct = 32;
        q.save_eager(memory).unwrap();
        assert!(!read(&path).contains("/tmp/p"), "{}", read(&path));
    }

    /// A setting deleted from the file by hand while dux runs is not put
    /// back by the next save from memory.
    #[test]
    fn the_writer_leaves_a_hand_deleted_key_deleted() {
        let dir = tempfile::TempDir::new().unwrap();
        let path = dir.path().join("config.toml");
        std::fs::write(&path, "[ui]\nleft_width_pct = 20\ncopy_on_select = true\n").unwrap();
        let mut memory = loaded(&path);
        let q = ConfigWriteQueue::with_base(path.clone(), &memory);
        std::fs::write(&path, "[ui]\ncopy_on_select = true\n").unwrap();
        memory.ui.copy_on_select = false;
        q.save_eager(memory).unwrap();
        let after = read(&path);
        assert!(!after.contains("left_width_pct"), "{after}");
        assert!(after.contains("copy_on_select = false"), "{after}");
    }

    /// The writer's first base is the text the loaded config was read from.
    #[test]
    fn the_writer_takes_its_first_base_from_the_loaded_text() {
        let dir = tempfile::TempDir::new().unwrap();
        let path = dir.path().join("config.toml");
        std::fs::write(&path, "[ui]\nleft_width_pct = 20\n").unwrap();
        let memory = loaded(&path);
        let q = ConfigWriteQueue::with_base(path.clone(), &memory);
        std::fs::write(&path, "[ui]\nleft_width_pct = 44\n").unwrap();
        q.save_eager(memory).unwrap();
        assert!(
            read(&path).contains("left_width_pct = 44"),
            "{}",
            read(&path)
        );
    }

    #[test]
    fn eager_save_persists_and_returns_ok() {
        let dir = tempfile::TempDir::new().unwrap();
        let path = dir.path().join("config.toml");
        // Seed an existing file so the patch path is exercised.
        std::fs::write(&path, "[env]\n").unwrap();
        let q = ConfigWriteQueue::new(path.clone());

        let mut cfg = Config::default();
        cfg.env.insert("FOO".into(), "bar".into());
        q.save_eager(cfg).expect("eager ok");

        assert!(read(&path).contains("FOO = \"bar\""));
    }

    /// Nobody waits on a lazy write, so a failure has no caller to report to:
    /// without this the only sign is the preference reverting at the next start.
    #[test]
    fn a_failed_lazy_write_reports_on_the_status_lane() {
        let (tx, rx) = mpsc::channel();
        let q = ConfigWriteQueue::with_status_lane(
            "/nonexistent/dir/config.toml".into(),
            tx,
            &Config::default(),
        );

        q.save_lazy(Config::default());
        q.flush();

        let event = rx
            .recv_timeout(Duration::from_secs(5))
            .expect("a status on the lane");
        let WorkerEvent::PollerStatus(status) = event else {
            panic!("a failed deferred write rides the poller-status lane");
        };
        assert_eq!(status.tone, crate::statusline::StatusTone::Warning);
        assert!(status.message.contains("gone after a restart"));
    }

    #[test]
    fn lazy_burst_coalesces_to_latest_within_deadline() {
        let dir = tempfile::TempDir::new().unwrap();
        let path = dir.path().join("config.toml");
        std::fs::write(&path, "[env]\n").unwrap();
        let q = ConfigWriteQueue::new(path.clone());

        for i in 0..50 {
            let mut cfg = Config::default();
            cfg.env.insert("N".into(), i.to_string());
            q.save_lazy(cfg);
        }
        // Flush forces the pending write to land deterministically.
        q.flush();
        assert!(
            read(&path).contains("N = \"49\""),
            "latest lazy must win: {}",
            read(&path)
        );
    }

    #[test]
    fn save_eager_after_writer_gone_errors_not_hangs() {
        let q = ConfigWriteQueue::with_dead_writer();
        let err = format!("{:?}", q.save_eager(Config::default()).unwrap_err());
        assert!(err.to_lowercase().contains("writer"), "got: {err}");
    }

    #[test]
    fn sustained_lazy_burst_still_lands_via_fixed_deadline() {
        let dir = tempfile::TempDir::new().unwrap();
        let path = dir.path().join("config.toml");
        std::fs::write(&path, "[env]\n").unwrap();
        let q = ConfigWriteQueue::new(path.clone());
        // Arrivals closer than the window for ~1s; the fixed deadline must fire a write.
        let start = std::time::Instant::now();
        let mut i = 0;
        while start.elapsed() < Duration::from_millis(900) {
            let mut cfg = Config::default();
            cfg.env.insert("N".into(), i.to_string());
            q.save_lazy(cfg);
            i += 1;
            std::thread::sleep(Duration::from_millis(50));
        }
        // Within ~one window after the first arrival a write should already exist.
        assert!(
            std::fs::read_to_string(&path).unwrap().contains("N = "),
            "deadline never fired"
        );
        q.flush();
    }

    #[test]
    fn lazy_during_barrier_is_dropped() {
        let dir = tempfile::TempDir::new().unwrap();
        let path = dir.path().join("config.toml");
        std::fs::write(&path, "[env]\nKEEP = \"recovered\"\n").unwrap();
        let q = ConfigWriteQueue::new(path.clone());

        {
            let _guard = q.quiesce(); // writer drained + paused
            // Operation's own write, synchronous-direct, while paused:
            let mut recovered = Config::default();
            recovered.env.insert("KEEP".into(), "recovered".into());
            crate::config_write::save_config_with(
                &path,
                &recovered,
                crate::config_write::Durability::Fsync,
            )
            .unwrap();
            // A concurrent stale lazy arrives during the barrier:
            let mut stale = Config::default();
            stale.env.insert("KEEP".into(), "stale".into());
            q.save_lazy(stale);
        } // guard drops → resume

        q.flush();
        let saved = std::fs::read_to_string(&path).unwrap();
        assert!(
            saved.contains("KEEP = \"recovered\""),
            "stale lazy clobbered the barrier write: {saved}"
        );
    }

    #[test]
    fn eager_during_barrier_gets_retry_not_stale_write() {
        let dir = tempfile::TempDir::new().unwrap();
        let path = dir.path().join("config.toml");
        std::fs::write(&path, "[env]\n").unwrap();
        let q = ConfigWriteQueue::new(path.clone());
        let guard = q.quiesce();
        let err = format!("{:?}", q.save_eager(Config::default()).unwrap_err());
        drop(guard);
        assert!(
            err.to_lowercase().contains("retry") || err.to_lowercase().contains("busy"),
            "got: {err}"
        );
    }

    /// Dropping the queue while a `QuiesceGuard` is still alive (a reload barrier
    /// left open, e.g. an `Engine` torn down mid-reload) must NOT deadlock. The
    /// guard holds a clone of the writer's channel sender, so the channel never
    /// disconnects; the paused writer must be stopped by an explicit shutdown
    /// signal, independent of guard drop order. The drop runs on a worker thread
    /// and signals completion so a regression times out here instead of hanging
    /// the whole suite.
    #[test]
    fn drop_with_open_barrier_does_not_deadlock() {
        let dir = tempfile::TempDir::new().unwrap();
        let path = dir.path().join("config.toml");
        std::fs::write(&path, "[env]\n").unwrap();

        let q = ConfigWriteQueue::new(path);
        // Open the barrier and keep the guard alive PAST the queue's drop.
        let guard = q.quiesce();

        let (done_tx, done_rx) = mpsc::sync_channel::<()>(1);
        let h = thread::spawn(move || {
            drop(q);
            let _ = done_tx.send(());
        });

        match done_rx.recv_timeout(Duration::from_secs(10)) {
            Ok(()) => h.join().unwrap(),
            Err(RecvTimeoutError::Timeout | RecvTimeoutError::Disconnected) => {
                // On a real regression drop(q) is genuinely deadlocked, so the spawned
                // thread cannot be joined (that would re-hang); we abandon it and fail.
                panic!("ConfigWriteQueue::drop deadlocked while a QuiesceGuard was still alive")
            }
        }
        // The guard outlives the queue; dropping it now sends Resume to a writer
        // that is already gone, a harmless no-op (mirrors Engine field order).
        drop(guard);
    }

    /// A pending lazy write is flushed when the queue is dropped (on clean process
    /// exit), not lost: the `Drop` impl is what writes it.
    #[test]
    fn lazy_pending_is_flushed_on_drop() {
        let dir = tempfile::TempDir::new().unwrap();
        let path = dir.path().join("config.toml");
        std::fs::write(&path, "[env]\n").unwrap();

        {
            let q = ConfigWriteQueue::new(path.clone());
            let mut cfg = Config::default();
            cfg.env.insert("DROP_MARKER".into(), "flushed".into());
            q.save_lazy(cfg);
        }

        let saved = std::fs::read_to_string(&path).unwrap_or_default();
        assert!(
            saved.contains("DROP_MARKER = \"flushed\""),
            "pending lazy write was NOT flushed on drop: {saved}"
        );
    }

    /// A lazy queued before a barrier opens must survive the quiesce-then-drop
    /// sequence (quiesce flushes it on pause entry; the drop must not lose it).
    #[test]
    fn lazy_before_barrier_is_flushed_on_drop() {
        let dir = tempfile::TempDir::new().unwrap();
        let path = dir.path().join("config.toml");
        std::fs::write(&path, "[env]\n").unwrap();

        let saved = {
            let q = ConfigWriteQueue::new(path.clone());
            let mut cfg = Config::default();
            cfg.env.insert("PRE_BARRIER".into(), "kept".into());
            q.save_lazy(cfg); // queued before the barrier
            let _guard = q.quiesce(); // drains the pre-barrier lazy, then pauses
            drop(q); // guard still alive → paused-writer drop path
            std::fs::read_to_string(&path).unwrap_or_default()
        };
        assert!(
            saved.contains("PRE_BARRIER = \"kept\""),
            "pre-barrier lazy was not flushed on drop: {saved}"
        );
    }

    /// A normal `quiesce()` call returns a guard with `is_acknowledged() == true`.
    #[test]
    fn quiesce_acknowledged_on_live_writer() {
        let dir = tempfile::TempDir::new().unwrap();
        let path = dir.path().join("config.toml");
        std::fs::write(&path, "[env]\n").unwrap();
        let q = ConfigWriteQueue::new(path);
        let guard = q.quiesce();
        assert!(
            guard.is_acknowledged(),
            "live writer must acknowledge the pause"
        );
    }

    /// A `quiesce()` on a queue whose writer has already exited returns a guard
    /// with `is_acknowledged() == false`: the barrier is not effective.
    #[test]
    fn quiesce_not_acknowledged_on_dead_writer() {
        let q = ConfigWriteQueue::with_dead_writer();
        let guard = q.quiesce();
        assert!(
            !guard.is_acknowledged(),
            "dead writer must not report acknowledgement"
        );
    }

    /// Dropping a live queue completes in well under `FLUSH_TIMEOUT`, proving the
    /// bounded join does not break the happy path.
    #[test]
    fn drop_completes_quickly_on_clean_writer() {
        let dir = tempfile::TempDir::new().unwrap();
        let path = dir.path().join("config.toml");
        std::fs::write(&path, "[env]\n").unwrap();
        let q = ConfigWriteQueue::new(path);
        let start = std::time::Instant::now();
        drop(q);
        assert!(
            start.elapsed() < std::time::Duration::from_secs(2),
            "drop took too long: {:?}",
            start.elapsed()
        );
    }

    fn with_env(name: &str, value: &str) -> Config {
        let mut cfg = Config::default();
        cfg.env.insert(name.into(), value.into());
        cfg
    }

    fn two_env(first: &str, first_value: &str, second: &str, second_value: &str) -> Config {
        let mut cfg = Config::default();
        cfg.env.insert(first.into(), first_value.into());
        cfg.env.insert(second.into(), second_value.into());
        cfg
    }

    /// A lazy save stored in the slot whose notice has not reached the writer:
    /// another caller between storing and sending, or one whose save replaced
    /// a slot that already had a notice out.
    fn store_without_notice(q: &ConfigWriteQueue, config: Config) {
        let mut slot = q.lazy.lock();
        slot.seq += 1;
        let seq = slot.seq;
        slot.latest = Some((seq, config));
    }

    /// A flush writes every lazy save made before it, its notice still on the
    /// way or not.
    #[test]
    fn a_flush_writes_a_lazy_whose_notice_has_not_arrived() {
        let dir = tempfile::TempDir::new().unwrap();
        let path = dir.path().join("config.toml");
        std::fs::write(&path, "[env]\n").unwrap();
        let q = ConfigWriteQueue::new(path.clone());
        store_without_notice(&q, with_env("C", "2"));
        q.flush();
        assert!(read(&path).contains("C = \"2\""), "{}", read(&path));
    }

    /// A barrier writes every lazy save made before it, its notice still on
    /// the way or not, rather than discarding it at the resume.
    #[test]
    fn a_barrier_writes_a_lazy_made_before_it() {
        let dir = tempfile::TempDir::new().unwrap();
        let path = dir.path().join("config.toml");
        std::fs::write(&path, "[env]\n").unwrap();
        let q = ConfigWriteQueue::new(path.clone());
        store_without_notice(&q, with_env("C", "2"));
        drop(q.quiesce());
        q.flush();
        assert!(read(&path).contains("C = \"2\""), "{}", read(&path));
    }

    /// A write queued for the writer thread runs after every save made before
    /// it, so it sees the file those saves wrote, and answers on its own lane.
    #[test]
    fn a_queued_write_runs_after_the_saves_made_before_it() {
        let dir = tempfile::TempDir::new().unwrap();
        let path = dir.path().join("config.toml");
        std::fs::write(&path, "[env]\n").unwrap();
        let q = ConfigWriteQueue::new(path.clone());
        store_without_notice(&q, with_env("C", "2"));
        let seen = Arc::new(std::sync::Mutex::new(String::new()));
        let written = Arc::clone(&seen);
        let write_path = path.clone();
        let done = q
            .run_after_pending_saves(move || {
                *written.lock().unwrap() = std::fs::read_to_string(&write_path)?;
                Ok(())
            })
            .expect("the writer thread is running");
        done.recv().unwrap().unwrap();
        assert!(
            seen.lock().unwrap().contains("C = \"2\""),
            "{}",
            seen.lock().unwrap()
        );
    }

    /// A settings save asked for after a queued write is not written before it:
    /// the write reads the file as its caller read it, so it cannot fail with a
    /// conflict the settings save caused.
    #[test]
    fn a_settings_save_asked_for_after_a_queued_write_lands_after_it() {
        let dir = tempfile::TempDir::new().unwrap();
        let path = dir.path().join("config.toml");
        std::fs::write(&path, "[env]\n").unwrap();
        let q = ConfigWriteQueue::new(path.clone());

        let (started_tx, started) = std::sync::mpsc::channel();
        let (release_tx, release) = std::sync::mpsc::channel::<()>();
        let ahead = q
            .run_after_pending_saves(move || {
                let _ = started_tx.send(());
                let _ = release.recv();
                Ok(())
            })
            .expect("the writer thread is running");
        started.recv().expect("the first write started");

        // Queued while the writer is still on the first write, so the settings
        // save below is asked for after this one.
        let seen = Arc::new(std::sync::Mutex::new(String::new()));
        let written = Arc::clone(&seen);
        let write_path = path.clone();
        let queued = q
            .run_after_pending_saves(move || {
                *written.lock().unwrap() = std::fs::read_to_string(&write_path)?;
                Ok(())
            })
            .expect("the writer thread is running");
        q.save_lazy(with_env("C", "2"));
        drop(release_tx);
        ahead.recv().unwrap().unwrap();
        queued.recv().unwrap().unwrap();
        assert!(
            !seen.lock().unwrap().contains("C = \"2\""),
            "a settings save asked for after the write must not be written before it: {}",
            seen.lock().unwrap()
        );

        q.flush();
        assert!(
            read(&path).contains("C = \"2\""),
            "the settings save still lands, after the write: {}",
            read(&path)
        );
    }

    fn envs(pairs: &[(&str, &str)]) -> Config {
        let mut cfg = Config::default();
        for (name, value) in pairs {
            cfg.env.insert((*name).into(), (*value).into());
        }
        cfg
    }

    /// Whether `needle` reaches the file within a few quiet windows, with
    /// nothing but the writer's own deadline to write it.
    fn lands_by_itself(path: &std::path::Path, needle: &str) -> bool {
        let until = Instant::now() + QUIET_WINDOW * 20;
        loop {
            if read(path).contains(needle) {
                return true;
            }
            if Instant::now() >= until {
                return false;
            }
            thread::sleep(Duration::from_millis(20));
        }
    }

    /// A write queued for the writer that records the file as it found it.
    fn recording_write(
        q: &ConfigWriteQueue,
        path: &std::path::Path,
    ) -> (Receiver<anyhow::Result<()>>, Arc<Mutex<String>>) {
        let seen = Arc::new(Mutex::new(String::new()));
        let written = Arc::clone(&seen);
        let write_path = path.to_path_buf();
        let done = q
            .run_after_pending_saves(move || {
                *written.lock().unwrap() = std::fs::read_to_string(&write_path)?;
                Ok(())
            })
            .expect("the writer thread is running");
        (done, seen)
    }

    /// A settings save waiting when a write is queued lands before that write,
    /// and a newer one that replaces it before the writer took either lands
    /// after it, by itself; neither loses a setting.
    #[test]
    fn a_waiting_settings_save_lands_before_a_queued_write_and_its_replacement_after() {
        let dir = tempfile::TempDir::new().unwrap();
        let path = dir.path().join("config.toml");
        std::fs::write(&path, "[env]\n").unwrap();
        let q = ConfigWriteQueue::new(path.clone());

        let (started_tx, started) = std::sync::mpsc::channel();
        let (release_tx, release) = std::sync::mpsc::channel::<()>();
        let ahead = q
            .run_after_pending_saves(move || {
                let _ = started_tx.send(());
                let _ = release.recv();
                Ok(())
            })
            .expect("the writer thread is running");
        started.recv().expect("the first write started");

        q.save_lazy(envs(&[("A", "1"), ("B", "1")]));
        let (queued, seen) = recording_write(&q, &path);
        q.save_lazy(envs(&[("A", "1"), ("B", "1"), ("C", "2")]));
        drop(release_tx);
        ahead.recv().unwrap().unwrap();
        queued.recv().unwrap().unwrap();
        let seen = seen.lock().unwrap().clone();
        assert!(
            seen.contains("A = \"1\"") && seen.contains("B = \"1\""),
            "the settings save asked for before the write is on disk when it runs: {seen}"
        );
        assert!(
            !seen.contains("C = \"2\""),
            "the settings save asked for after the write is not written before it: {seen}"
        );

        assert!(
            lands_by_itself(&path, "C = \"2\""),
            "the newer settings save lands after the write: {}",
            read(&path)
        );
        let after = read(&path);
        assert!(
            after.contains("A = \"1\"") && after.contains("B = \"1\""),
            "{after}"
        );
    }

    /// A queue whose writer the test steps through its real receive path, one
    /// input at a time, with the writer's state.
    fn stepped_queue(
        path: &std::path::Path,
    ) -> (ConfigWriteQueue, Receiver<WriteMsg>, WriterState) {
        std::fs::write(path, "[env]\n").unwrap();
        let (tx, rx) = mpsc::channel();
        let q = ConfigWriteQueue {
            tx,
            writer: None,
            lazy: Arc::default(),
            last_written: Arc::default(),
            eager_wait: AtomicU64::new(nanos(EAGER_TIMEOUT)),
            late_limit: LATE_SAVE_LIMIT,
        };
        let state = WriterState {
            base: base_read_from("[env]\n"),
            pending: None,
            written_seq: 0,
            deadline: None,
            last_written: Arc::default(),
        };
        (q, rx, state)
    }

    fn step(
        q: &ConfigWriteQueue,
        rx: &Receiver<WriteMsg>,
        path: &std::path::Path,
        state: &mut WriterState,
    ) {
        let input = receive_writer_input(rx, state.deadline);
        handle_writer_input(input, rx, path, &q.lazy, state, None);
    }

    /// A settings save asked for after `run_after_pending_saves` is never
    /// written ahead of that write, even when the writer's quiet window runs
    /// out before it reads the write.
    #[test]
    fn a_settings_save_after_a_queued_write_waits_for_it_past_the_quiet_window() {
        let dir = tempfile::TempDir::new().unwrap();
        let path = dir.path().join("config.toml");
        let (q, rx, mut state) = stepped_queue(&path);

        q.save_lazy(envs(&[("A", "1")]));
        let (done, seen) = recording_write(&q, &path);
        q.save_lazy(envs(&[("A", "1"), ("C", "2")]));
        // The older save's notice is ignored while the write is queued, so the
        // quiet window passes with no deadline armed and the writer's next input
        // is the write itself.
        step(&q, &rx, &path, &mut state);
        thread::sleep(QUIET_WINDOW + Duration::from_millis(50));
        step(&q, &rx, &path, &mut state);
        while done.try_recv().is_err() {
            step(&q, &rx, &path, &mut state);
        }
        let seen = seen.lock().unwrap().clone();
        assert!(seen.contains("A = \"1\""), "{seen}");
        assert!(
            !seen.contains("C = \"2\""),
            "the settings save asked for after the write is not written before it: {seen}"
        );

        while !read(&path).contains("C = \"2\"") && state.deadline.is_some() {
            step(&q, &rx, &path, &mut state);
        }
        assert!(read(&path).contains("C = \"2\""), "{}", read(&path));
        drop(rx);
    }

    /// A settings save asked for after `run_after_pending_saves` does not
    /// replace an older one already pending in the writer ahead of that write:
    /// the newest save asked for before the write lands before it.
    #[test]
    fn a_settings_save_after_a_queued_write_never_displaces_one_pending_before_it() {
        let dir = tempfile::TempDir::new().unwrap();
        let path = dir.path().join("config.toml");
        let (q, rx, mut state) = stepped_queue(&path);

        q.save_lazy(envs(&[("A", "0")]));
        step(&q, &rx, &path, &mut state);
        q.save_lazy(envs(&[("A", "1"), ("B", "1")]));
        let (done, seen) = recording_write(&q, &path);
        q.save_lazy(envs(&[("A", "1"), ("B", "1"), ("C", "2")]));
        while done.try_recv().is_err() {
            step(&q, &rx, &path, &mut state);
        }
        let seen = seen.lock().unwrap().clone();
        assert!(
            seen.contains("A = \"1\"") && seen.contains("B = \"1\""),
            "the newest settings save asked for before the write is on disk when it runs: {seen}"
        );
        assert!(
            !seen.contains("C = \"2\""),
            "the settings save asked for after the write is not written before it: {seen}"
        );

        while !read(&path).contains("C = \"2\"") && state.deadline.is_some() {
            step(&q, &rx, &path, &mut state);
        }
        assert!(read(&path).contains("C = \"2\""), "{}", read(&path));
        drop(rx);
    }

    /// A settings save made while a reload holds the writer is a stale snapshot
    /// of the config the reload replaced, and is dropped whether it came before
    /// or after a write queued during the same reload. The write runs once the
    /// reload ends, and a settings save made after the reload is written by itself.
    fn a_reload_drops_its_stale_settings_save_around_a_queued_write(stale: StaleSave) {
        let dir = tempfile::TempDir::new().unwrap();
        let path = dir.path().join("config.toml");
        std::fs::write(&path, "[env]\n").unwrap();
        let q = ConfigWriteQueue::new(path.clone());

        let guard = q.quiesce();
        assert!(guard.is_acknowledged());
        crate::config_write::save_config_with(
            &path,
            &with_env("KEEP", "recovered"),
            crate::config_write::Durability::Fsync,
        )
        .unwrap();
        if stale == StaleSave::BeforeWrite {
            q.save_lazy(with_env("KEEP", "stale"));
        }
        let (queued, seen) = recording_write(&q, &path);
        if stale == StaleSave::AfterWrite {
            q.save_lazy(with_env("KEEP", "stale"));
        }
        drop(guard);
        queued.recv().unwrap().unwrap();
        let seen = seen.lock().unwrap().clone();
        assert!(
            seen.contains("KEEP = \"recovered\""),
            "the write runs on the reloaded file: {seen}"
        );

        thread::sleep(QUIET_WINDOW * 2);
        assert!(
            read(&path).contains("KEEP = \"recovered\""),
            "a stale settings save overwrote the reloaded file: {}",
            read(&path)
        );

        q.save_lazy(two_env("KEEP", "recovered", "LATER", "1"));
        assert!(
            lands_by_itself(&path, "LATER = \"1\""),
            "a settings save after the reload is written by itself: {}",
            read(&path)
        );
    }

    /// When a reload's stale settings save is made, beside the write queued
    /// during that reload.
    #[derive(Clone, Copy, PartialEq, Eq)]
    enum StaleSave {
        BeforeWrite,
        AfterWrite,
    }

    #[test]
    fn a_reload_drops_a_stale_settings_save_made_before_a_write_it_queued() {
        a_reload_drops_its_stale_settings_save_around_a_queued_write(StaleSave::BeforeWrite);
    }

    #[test]
    fn a_reload_drops_a_stale_settings_save_made_after_a_write_it_queued() {
        a_reload_drops_its_stale_settings_save_around_a_queued_write(StaleSave::AfterWrite);
    }

    /// A write queued while a reload holds the writer runs once the barrier
    /// lets go, rather than failing as a save made during the barrier does: it
    /// never runs while the barrier is still held.
    #[test]
    fn a_queued_write_waits_out_a_barrier() {
        let dir = tempfile::TempDir::new().unwrap();
        let path = dir.path().join("config.toml");
        std::fs::write(&path, "[env]\n").unwrap();
        let q = ConfigWriteQueue::new(path.clone());
        store_without_notice(&q, with_env("C", "2"));
        let guard = q.quiesce();
        assert!(guard.is_acknowledged());
        let seen = Arc::new(std::sync::Mutex::new(String::new()));
        let written = Arc::clone(&seen);
        let write_path = path.clone();
        let done = q
            .run_after_pending_saves(move || {
                *written.lock().unwrap() = std::fs::read_to_string(&write_path)?;
                Ok(())
            })
            .expect("the writer thread is running");
        // The barrier is still held, so the write must still be waiting: it
        // answers only once the barrier lets go.
        std::thread::sleep(std::time::Duration::from_millis(100));
        assert!(
            matches!(done.try_recv(), Err(mpsc::TryRecvError::Empty)),
            "the queued write ran while the barrier was still held"
        );
        drop(guard);
        done.recv().unwrap().unwrap();
        assert!(
            seen.lock().unwrap().contains("C = \"2\""),
            "{}",
            seen.lock().unwrap()
        );
    }

    /// An eager save that reaches the writer after a newer one never writes
    /// its older snapshot over it.
    #[test]
    fn an_older_eager_save_never_overwrites_a_newer_one() {
        let dir = tempfile::TempDir::new().unwrap();
        let path = dir.path().join("config.toml");
        std::fs::write(&path, "[env]\n").unwrap();
        let q = ConfigWriteQueue::new(path.clone());
        for (seq, value) in [(5, "newer"), (3, "older")] {
            let (reply, answer) = mpsc::sync_channel(1);
            q.tx.send(WriteMsg::Eager {
                seq,
                config: Box::new(with_env("V", value)),
                provider_renames: Vec::new(),
                reply,
                ticket: new_ticket(),
            })
            .unwrap();
            answer.recv().unwrap().unwrap();
        }
        assert!(read(&path).contains("V = \"newer\""), "{}", read(&path));
    }

    /// A passed deadline is answered before a message waiting in the channel,
    /// so a steady stream cannot hold a pending save back.
    #[test]
    fn a_passed_deadline_comes_before_a_waiting_message() {
        let (tx, rx) = mpsc::channel();
        tx.send(WriteMsg::Lazy).unwrap();
        let passed = Instant::now()
            .checked_sub(Duration::from_millis(1))
            .unwrap();
        assert!(matches!(receive_writer_input(&rx, Some(passed)), Ok(None)));
    }

    /// A barrier that never held (the writer was stalled, so no reload ran)
    /// keeps the lazy saves made while it waited.
    #[test]
    fn a_barrier_that_never_held_keeps_its_lazy_saves() {
        let dir = tempfile::TempDir::new().unwrap();
        let path = dir.path().join("config.toml");
        std::fs::write(&path, "[env]\n").unwrap();
        let q = ConfigWriteQueue::new(path.clone());
        let held = crate::config_write::ConfigFileLock::acquire(&path).unwrap();
        let (reply, answer) = mpsc::sync_channel(1);
        assert!(
            q.lazy
                .send_eager(&q.tx, Config::default(), Vec::new(), reply, queued())
        );
        let guard = q.quiesce();
        assert!(!guard.is_acknowledged());
        drop(held);
        answer.recv().unwrap().unwrap();
        // Answered by the paused writer, so the save below is made during
        // the pause.
        q.flush();
        q.save_lazy(with_env("C", "kept"));
        drop(guard);
        q.flush();
        assert!(read(&path).contains("C = \"kept\""), "{}", read(&path));
    }

    /// A burst of lazy saves while the writer is stuck on the disk still ends
    /// with the newest one written.
    #[test]
    fn the_newest_lazy_lands_after_a_stalled_burst() {
        let dir = tempfile::TempDir::new().unwrap();
        let path = dir.path().join("config.toml");
        std::fs::write(&path, "[env]\n").unwrap();
        let q = ConfigWriteQueue::new(path.clone());
        let held = crate::config_write::ConfigFileLock::acquire(&path).unwrap();
        // An eager save the writer takes first and then waits on the lock in.
        let (reply, answer) = mpsc::sync_channel(1);
        assert!(
            q.lazy
                .send_eager(&q.tx, Config::default(), Vec::new(), reply, queued())
        );
        for i in 0..300 {
            let mut cfg = Config::default();
            cfg.env.insert("N".into(), i.to_string());
            q.save_lazy(cfg);
        }
        drop(held);
        answer.recv().unwrap().unwrap();
        q.flush();
        assert!(read(&path).contains("N = \"299\""), "{}", read(&path));
    }

    /// Lazies sent during an open barrier are discarded by the paused writer,
    /// and a lazy sent after it still lands.
    #[test]
    fn a_lazy_after_a_barrier_still_lands() {
        let dir = tempfile::TempDir::new().unwrap();
        let path = dir.path().join("config.toml");
        std::fs::write(&path, "[env]\n").unwrap();
        let q = ConfigWriteQueue::new(path.clone());

        {
            let _guard = q.quiesce(); // writer drained + paused
            // Send a burst during the barrier; all are discarded by the paused writer.
            for i in 0..300 {
                let mut cfg = Config::default();
                cfg.env.insert("N".into(), i.to_string());
                q.save_lazy(cfg);
            }
        } // guard drops → resume

        let mut cfg = Config::default();
        cfg.env.insert("AFTER".into(), "barrier".into());
        q.save_lazy(cfg);
        q.flush();
        let saved = read(&path);
        assert!(saved.contains("AFTER = \"barrier\""), "{saved}");
        assert!(!saved.contains("N = "), "{saved}");
    }

    fn queued() -> Ticket {
        new_ticket()
    }

    fn stalled_queue(path: &std::path::Path) -> ConfigWriteQueue {
        std::fs::write(path, "[env]\n").unwrap();
        let q = ConfigWriteQueue::with_base(path.to_path_buf(), &loaded(path));
        q.set_eager_wait(Duration::from_millis(50));
        q
    }

    fn still_writing(answer: Result<(), EagerSaveError>) -> PendingConfigSave {
        match answer {
            Err(EagerSaveError::StillWriting(pending)) => pending,
            other => panic!("expected the save to be still writing, got {other:?}"),
        }
    }

    /// A save the writer started and then waited on another program's lock for
    /// is followed, not given up, and is saved once the lock is let go.
    #[test]
    fn a_save_held_up_by_the_lock_is_followed_to_saved() {
        let dir = tempfile::TempDir::new().unwrap();
        let path = dir.path().join("config.toml");
        let q = stalled_queue(&path);
        let held = crate::config_write::ConfigFileLock::acquire(&path).unwrap();
        let pending = still_writing(q.save_eager(with_env("V", "new")));
        drop(held);
        assert_eq!(pending.wait(), Ok(()));
        assert!(read(&path).contains("V = \"new\""), "{}", read(&path));
    }

    /// A save still queued when its follow's limit runs out is withdrawn and never
    /// reaches the file, even once the write ahead of it ends.
    #[test]
    fn a_save_still_queued_at_its_limit_is_withdrawn_and_never_lands() {
        let dir = tempfile::TempDir::new().unwrap();
        let path = dir.path().join("config.toml");
        let mut q = stalled_queue(&path);
        q.set_late_limit(Duration::from_millis(100));
        let held = crate::config_write::ConfigFileLock::acquire(&path).unwrap();
        let first = still_writing(q.save_eager(with_env("A", "first")));
        let mut second = with_env("A", "first");
        second.env.insert("B".into(), "second".into());
        let second = still_writing(q.save_eager(second));
        let ended = second.wait_within_limit().expect("withdrawn, not stalled");
        assert!(
            ended.as_ref().is_err_and(|why| why.contains("withdrew")),
            "{ended:?}"
        );
        drop(held);
        assert_eq!(first.wait(), Ok(()));
        q.flush();
        let after = read(&path);
        assert!(after.contains("A = \"first\""), "{after}");
        assert!(!after.contains("B = "), "{after}");
    }

    /// A save the writer is still writing when its follow's limit runs out is
    /// handed back as stalled, and its outcome still arrives.
    #[test]
    fn a_save_being_written_at_its_limit_is_stalled_and_still_ends() {
        let dir = tempfile::TempDir::new().unwrap();
        let path = dir.path().join("config.toml");
        let mut q = stalled_queue(&path);
        q.set_late_limit(Duration::from_millis(100));
        let held = crate::config_write::ConfigFileLock::acquire(&path).unwrap();
        let pending = still_writing(q.save_eager(with_env("V", "late")));
        let stalled = pending
            .wait_within_limit()
            .expect_err("still being written");
        drop(held);
        assert_eq!(stalled.wait(), Ok(()));
        assert!(read(&path).contains("V = \"late\""), "{}", read(&path));
    }

    /// A save that waits behind a lazy save's flush, itself held on another
    /// program's lock for about three seconds, lands and is answered as saved.
    #[test]
    fn a_save_queued_behind_a_held_lazy_flush_lands_and_is_saved() {
        let dir = tempfile::TempDir::new().unwrap();
        let path = dir.path().join("config.toml");
        let q = stalled_queue(&path);
        let held = crate::config_write::ConfigFileLock::acquire(&path).unwrap();
        q.save_lazy(with_env("LAZY", "flushed"));
        let (ack, flushed) = mpsc::sync_channel(1);
        q.tx.send(WriteMsg::Flush(ack)).unwrap();
        let pending = still_writing(q.save_eager(with_env("V", "queued")));
        std::thread::sleep(Duration::from_secs(3));
        drop(held);
        flushed.recv().unwrap();
        assert_eq!(pending.wait(), Ok(()));
        assert!(read(&path).contains("V = \"queued\""), "{}", read(&path));
    }

    /// A followed save that then fails says so, and leaves the file as it was.
    #[test]
    fn a_followed_save_that_fails_reports_the_failure() {
        use std::os::unix::fs::PermissionsExt;
        let dir = tempfile::TempDir::new().unwrap();
        let path = dir.path().join("config.toml");
        let q = stalled_queue(&path);
        let held = crate::config_write::ConfigFileLock::acquire(&path).unwrap();
        let pending = still_writing(q.save_eager(with_env("V", "new")));
        let mode = |bits| std::fs::Permissions::from_mode(bits);
        std::fs::set_permissions(dir.path(), mode(0o500)).unwrap();
        drop(held);
        let ended = pending.wait();
        std::fs::set_permissions(dir.path(), mode(0o700)).unwrap();
        assert!(ended.is_err(), "{ended:?}");
        assert!(!read(&path).contains("V = "), "{}", read(&path));
    }

    /// A late save memory never took stays in the file through the next save
    /// memory makes, which still holds the values from before it.
    #[test]
    fn a_late_save_is_not_undone_by_the_next_save_from_memory() {
        let dir = tempfile::TempDir::new().unwrap();
        let path = dir.path().join("config.toml");
        let q = stalled_queue(&path);
        let memory = loaded(&path);
        let held = crate::config_write::ConfigFileLock::acquire(&path).unwrap();
        let mut candidate = memory.clone();
        candidate.env.insert("V".into(), "late".into());
        let pending = still_writing(q.save_eager(candidate));
        drop(held);
        assert_eq!(pending.wait(), Ok(()));
        let mut next = memory;
        next.ui.copy_on_select = !next.ui.copy_on_select;
        q.save_lazy(next);
        q.flush();
        let after = read(&path);
        assert!(after.contains("V = \"late\""), "{after}");
        assert!(after.contains("copy_on_select"), "{after}");
    }
}
