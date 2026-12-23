//! `ChangesService`: the per-session changed-files cache, single-flight git
//! compute, monotonic `rev` chokepoint, and the interest-driven supervised
//! poller behind `GET /api/v1/sessions/:id/changes` and the `session.changes`
//! event.
//!
//! Held in [`crate::server::AppState`] as an `Arc<ChangesService>`. The poller is
//! spawned once at construction (see [`ChangesService::new`]).
//!
//! `compute(id)` resolves the session's worktree, runs `git status` off the
//! reactor, sorts both lists by `(path, status)` and compares them to the cached
//! previous lists. A real difference, or a recovery from an error state, bumps the
//! SQLite-persisted per-session `rev` through the one chokepoint
//! ([`crate::engine_actor::EngineHandle::next_changes_rev`]) and emits
//! `session.changes`; the client re-GETs and applies only a newer `rev`.
//!
//! Concurrent callers for one cold session collapse to a single git compute. The
//! owner publishes a `watch::Receiver<bool>` under the inflight lock and late
//! callers wait on it, then re-read the cache. A drop guard clears the inflight
//! slot and wakes waiters on every exit path, cancellation included, and a waiter
//! that wakes to an absent cache re-elects an owner rather than reporting an error.

use std::collections::{HashMap, HashSet};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, Weak};
use std::time::{Duration, Instant};

use futures_util::StreamExt;
use tokio::sync::watch;

use dux_core::model::ChangedFile;
use dux_core::viewmodel::ChangedFileView;

use crate::engine_actor::EngineHandle;
use crate::event_bus::{Event, EventBus};

/// How long a cached git error is served before a fresh compute is attempted, so
/// repeated GETs during a transient lock/rebase do not each spawn git.
const ERROR_TTL: Duration = Duration::from_secs(2);

/// Poll cadence when an agent PTY is live (changes are likely) versus idle.
const POLL_ACTIVE: Duration = Duration::from_secs(2);
const POLL_IDLE: Duration = Duration::from_secs(10);

/// Disk-existence check cadence for managed working copies, running or idle.
const EXISTENCE_CHECK_INTERVAL: Duration = Duration::from_secs(2);

/// Poll and existence-check cadences for [`ChangesService`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct PollTimings {
    /// Full git poll cadence while any agent or terminal process is running.
    pub active: Duration,
    /// Full git poll cadence while nothing is running.
    pub idle: Duration,
    /// Managed working-copy existence-check cadence, running or idle.
    pub existence: Duration,
}

impl Default for PollTimings {
    fn default() -> Self {
        Self {
            active: POLL_ACTIVE,
            idle: POLL_IDLE,
            existence: EXISTENCE_CHECK_INTERVAL,
        }
    }
}

thread_local! {
    static NEXT_POLL_TIMINGS: std::cell::Cell<Option<PollTimings>> =
        const { std::cell::Cell::new(None) };
}

/// Apply `timings` to any [`ChangesService`] constructed inside `f` on this thread.
pub fn with_poll_timings<R>(timings: PollTimings, f: impl FnOnce() -> R) -> R {
    struct Reset(Option<PollTimings>);
    impl Drop for Reset {
        fn drop(&mut self) {
            NEXT_POLL_TIMINGS.with(|slot| slot.set(self.0));
        }
    }
    let prev = NEXT_POLL_TIMINGS.with(|slot| slot.replace(Some(timings)));
    let _reset = Reset(prev);
    f()
}

/// Per-session timeout for one poll-tick compute, so one slow/locked repo cannot
/// stall the fan-out across the other interested sessions.
const PER_SESSION_TIMEOUT: Duration = Duration::from_secs(15);

/// Bounded fan-out across interested sessions per poll tick.
const POLL_FANOUT: usize = 8;

/// Backoff before restarting the poll loop after a panic.
const POLL_RESTART_BACKOFF: Duration = Duration::from_secs(1);

/// How long a session's cache entry lingers after its interest reaches zero, a short
/// grace so a quick unsubscribe/resubscribe (a reconnect) does not throw away a valid entry.
const EVICT_GRACE: Duration = Duration::from_secs(30);

/// Lock a `Mutex` poison-tolerantly: these maps are plain caches whose invariants
/// the next compute re-establishes, so a recovered guard beats propagating one panic.
fn lock<T>(m: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    m.lock().unwrap_or_else(std::sync::PoisonError::into_inner)
}

/// Which mode produced a cached listing, so switching between plain-folder and
/// git mode (e.g. after `git init`) always bumps `rev` even when row text matches.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum ListingKind {
    Git,
    PlainFolder,
    Quiet,
}

/// One cached changed-files result for a session.
enum Cached {
    /// A successful compute. `prev` is the sorted (staged, unstaged) lists used for
    /// change detection and served verbatim to GETs.
    Ok {
        rev: u64,
        /// The invalidation generation observed when this compute started reading,
        /// so a waiter requiring a newer one re-elects rather than accepting a stale snapshot.
        generation: u64,
        kind: ListingKind,
        prev: (Vec<ChangedFileView>, Vec<ChangedFileView>),
    },
    /// A failed compute, served as `503 + Retry-After`, or a refusal as `422`, until
    /// [`ERROR_TTL`] elapses.
    Err {
        rev: u64,
        /// The invalidation generation observed when this compute started (mirrors
        /// `Ok::generation` so the waiter freshness check is uniform across variants).
        generation: u64,
        at: Instant,
        /// The listing from before a change, kept when the read the change asked for
        /// failed: served as stale in place of the 503, with its own `rev`, until a read succeeds.
        previous: Option<(u64, Lists)>,
        /// Why dux read nothing, when git found the folder no longer what the
        /// agent's verdict says: served in place of any listing.
        refused: Option<dux_core::prose::Prose>,
    },
}

/// A sorted (staged, unstaged) pair of wire rows.
type Lists = (Vec<ChangedFileView>, Vec<ChangedFileView>);

/// How a compute takes its place in the worktree's lane (see
/// [`dux_core::changes_lane`]).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Read {
    /// The poll tick: reads only when the lane is idle, and otherwise stores
    /// nothing and counts as nothing.
    Poll,
    /// A read somebody waits on (a GET, an explicit refresh): it waits
    /// a bounded time for its turn and then reads without the lock.
    Request,
    /// A background refresh after a mutation: skips unwatched plain folders so
    /// edits from another surface (such as the standalone editor) do not read a
    /// folder whose Changes pane is hidden.
    Invalidate,
}

impl Cached {
    /// The invalidation generation this entry's compute observed at start.
    fn generation(&self) -> u64 {
        match self {
            Cached::Ok { generation, .. } | Cached::Err { generation, .. } => *generation,
        }
    }
}

/// The result of [`ChangesService::get`] before HTTP projection.
pub(crate) struct ChangesResponse {
    pub(crate) rev: u64,
    pub(crate) staged: Vec<ChangedFileView>,
    pub(crate) unstaged: Vec<ChangedFileView>,
}

/// Why a changed-files read could not be served.
pub(crate) enum GitError {
    /// The session id is unknown (no worktree). The handler maps this to 404.
    SessionNotFound,
    /// A git lock/rebase or other git failure. The handler maps this to
    /// `503 + Retry-After`. The failure's text is logged where it happens.
    Git,
    /// git found the folder no longer what the agent's verdict says, so
    /// nothing was read there: the folder's sentence.
    Refused(dux_core::prose::Prose),
    /// The engine could not say whether the session exists.
    Unanswered(crate::engine_actor::Unanswered),
}

/// The per-session changed-files cache, its single-flight compute and the
/// poller that pushes a `session.changes` signal when a listing moves.
pub(crate) struct ChangesService {
    engine: EngineHandle,
    bus: Arc<EventBus>,
    cache: Mutex<HashMap<String, Cached>>,
    /// Single-flight registry: a session id maps to a receiver that flips `true`
    /// when the owning compute finishes (success or cancellation).
    inflight: Mutex<HashMap<String, watch::Receiver<bool>>>,
    /// What each session's last failed git read said, so one that repeats every
    /// round of the poll reaches dux.log once.
    read_failures: Mutex<dux_core::command_output::RepeatedFailures<String>>,
    /// The sessions whose working-copy existence check timed out in its last round, kept
    /// apart from `read_failures` so the two timeouts do not make each other log again.
    existence_timeouts: Mutex<dux_core::command_output::RepeatedFailures<String>>,
    /// First time each cache entry was seen with zero interest, for grace eviction.
    uninterested_since: Mutex<HashMap<String, Instant>>,
    /// Each session's monotonic invalidation generation, bumped after a change to its files;
    /// an entry stamped older than it is never served as current, and a waiter re-elects.
    invalidations: Mutex<HashMap<String, u64>>,
    /// How long a [`Read::Request`] waits for its turn: always
    /// [`dux_core::changes_lane::REQUEST_TURN_WAIT`] outside tests.
    request_turn_wait: Mutex<Duration>,
    /// Live poll and existence-check cadences; changing this wakes both loops.
    timings_tx: watch::Sender<PollTimings>,
    /// Shared line-count cache for plain-folder top-level and subfolder listings.
    plain_folder_cache: Arc<dux_core::plain_folder::LineCountCache>,
    /// Total git computes run. Test instrumentation for the single-flight test.
    compute_count: AtomicUsize,
    /// Full listings read outside the cache to validate a folder-children request;
    /// test instrumentation, absent outside tests.
    #[cfg(test)]
    fresh_validation_reads: AtomicUsize,
    /// Callers that joined a compute already in flight as waiters; test
    /// instrumentation, absent outside tests.
    #[cfg(test)]
    waiters_joined: AtomicUsize,
}

/// What kind of failure a cached error records, which decides whether it may
/// replace a cached success.
#[derive(Clone, Debug, PartialEq, Eq)]
enum Failure {
    /// Git genuinely failed: a now-stale success yields to the error.
    Real,
    /// git found the folder no longer what the agent's verdict says and read
    /// nothing, for the reason given: a now-stale success yields to it.
    Refused(dux_core::prose::Prose),
    /// A poll tick gave up waiting: it never replaces a concurrent success.
    Timeout,
}

impl ChangesService {
    /// Build the service and spawn the supervised poll loop; must be called inside a
    /// tokio runtime context (the flip wraps its `build_app` in `runtime.enter()`).
    pub(crate) fn new(engine: EngineHandle, bus: Arc<EventBus>) -> Arc<Self> {
        let initial_timings = NEXT_POLL_TIMINGS
            .with(std::cell::Cell::get)
            .unwrap_or_default();
        let (timings_tx, _) = watch::channel(initial_timings);
        let svc = Arc::new(Self {
            engine,
            bus,
            cache: Mutex::new(HashMap::new()),
            inflight: Mutex::new(HashMap::new()),
            read_failures: Mutex::new(dux_core::command_output::RepeatedFailures::default()),
            existence_timeouts: Mutex::new(dux_core::command_output::RepeatedFailures::default()),
            uninterested_since: Mutex::new(HashMap::new()),
            invalidations: Mutex::new(HashMap::new()),
            request_turn_wait: Mutex::new(dux_core::changes_lane::REQUEST_TURN_WAIT),
            timings_tx,
            plain_folder_cache: Arc::new(dux_core::plain_folder::LineCountCache::new()),
            compute_count: AtomicUsize::new(0),
            #[cfg(test)]
            fresh_validation_reads: AtomicUsize::new(0),
            #[cfg(test)]
            waiters_joined: AtomicUsize::new(0),
        });
        Self::spawn_poller(Arc::downgrade(&svc));
        Self::spawn_existence_checker(Arc::downgrade(&svc));
        svc
    }

    /// Supervisor: run the poll loop, restarting it on panic with backoff. Holds
    /// only a `Weak` so the service (and thus the loop) drops when `AppState` does.
    fn spawn_poller(weak: Weak<Self>) {
        tokio::spawn(async move {
            loop {
                let weak_inner = Weak::clone(&weak);
                let handle = tokio::spawn(async move { Self::poll_loop(weak_inner).await });
                match handle.await {
                    Err(join_err) if join_err.is_panic() => {
                        dux_core::logger::error(&format!(
                            "changed-files poller panicked; restarting after backoff: {join_err}"
                        ));
                        // Surface the degradation before the restart, keyed so a repeated restart
                        // replaces rather than stacks, in the words the terminal UI's poller uses.
                        let Some(svc) = weak.upgrade() else {
                            break;
                        };
                        svc.engine.post_status(dux_core::poller_status::restarted(
                            dux_core::poller_status::CHANGED_FILES_LABEL,
                            dux_core::poller_status::CHANGED_FILES_FEATURE,
                        ));
                        tokio::time::sleep(POLL_RESTART_BACKOFF).await;
                    }
                    // A clean exit (the service was dropped, so stop supervising)
                    // or a cancel (runtime shutdown): nothing to restart.
                    Ok(()) | Err(_) => break,
                }
            }
        });
    }

    fn spawn_existence_checker(weak: Weak<Self>) {
        tokio::spawn(async move {
            loop {
                let weak_inner = Weak::clone(&weak);
                let handle = tokio::spawn(async move { Self::existence_loop(weak_inner).await });
                match handle.await {
                    Err(join_err) if join_err.is_panic() => {
                        dux_core::logger::error(&format!(
                            "working-copy existence checker panicked; restarting after backoff: \
                             {join_err}"
                        ));
                        let Some(svc) = weak.upgrade() else {
                            break;
                        };
                        svc.engine.post_status(dux_core::poller_status::restarted(
                            dux_core::poller_status::CHANGED_FILES_LABEL,
                            dux_core::poller_status::CHANGED_FILES_FEATURE,
                        ));
                        tokio::time::sleep(POLL_RESTART_BACKOFF).await;
                    }
                    Ok(()) | Err(_) => break,
                }
            }
        });
    }

    async fn existence_loop(weak: Weak<Self>) {
        let mut timings_rx = match weak.upgrade() {
            Some(svc) => svc.timings_tx.subscribe(),
            None => return,
        };
        loop {
            let interval = timings_rx.borrow_and_update().existence;
            tokio::select! {
                () = tokio::time::sleep(interval) => {}
                res = timings_rx.changed() => {
                    if res.is_err() {
                        return;
                    }
                    continue;
                }
            }

            let Some(svc) = weak.upgrade() else {
                return;
            };
            if svc.engine.shutdown_flag().load(Ordering::SeqCst) {
                return;
            }
            let sessions = svc.bus.interested_sessions();
            if !sessions.is_empty() {
                svc.check_working_copies_exist(sessions).await;
            }
        }
    }

    async fn check_working_copies_exist(self: &Arc<Self>, sessions: Vec<String>) {
        let Ok(targets) = self.engine.managed_working_copies(sessions).await else {
            return;
        };
        futures_util::stream::iter(targets)
            .for_each_concurrent(POLL_FANOUT, |(session_id, worktree, known)| {
                let svc = Arc::clone(self);
                async move {
                    let looked = std::time::Instant::now();
                    let observed = match tokio::time::timeout(
                        PER_SESSION_TIMEOUT,
                        tokio::task::spawn_blocking(move || {
                            dux_core::git::managed_worktree_status(&worktree)
                        }),
                    )
                    .await
                    {
                        Ok(Ok(status)) => {
                            lock(&svc.existence_timeouts).recovered(&session_id);
                            status
                        }
                        Ok(Err(join_err)) => {
                            dux_core::logger::warn(&format!(
                                "working-copy existence check task failed for session \
                                 {session_id}: {join_err}"
                            ));
                            return;
                        }
                        Err(_) => {
                            if !svc.engine.shutdown_flag().load(Ordering::SeqCst) {
                                svc.log_existence_timeout(&session_id);
                            }
                            return;
                        }
                    };
                    if observed != known {
                        let applied = svc
                            .engine
                            .record_managed_worktree_status(session_id.clone(), observed, looked)
                            .await
                            == Ok(true);
                        if !applied {
                            return;
                        }
                    }
                    if !observed.changes_panel_works()
                        && (observed != known || svc.has_cached_err(&session_id))
                    {
                        svc.empty_for_missing_folder(&session_id).await;
                    }
                }
            })
            .await;
    }

    /// Replace the session's cached file lists with empty ones, telling a browser
    /// that shows them, after a verdict that the agent's folder is gone.
    pub(crate) async fn empty_for_missing_folder(self: &Arc<Self>, session_id: &str) {
        let generation = self.invalidation_of(session_id);
        self.store_ok_and_maybe_emit(
            session_id,
            generation,
            ListingKind::Quiet,
            Vec::new(),
            Vec::new(),
        )
        .await;
    }

    /// A poll round's compute that ran past [`PER_SESSION_TIMEOUT`]: cached as an error,
    /// so a slow or locked repo escalates the keyed-Warning streak like a git failure.
    async fn record_poll_timeout(self: &Arc<Self>, session_id: &str) {
        // A shutdown that began mid-compute leaves the engine unable to answer, so this
        // timeout is expected and is not a cached error.
        if self.engine.shutdown_flag().load(Ordering::SeqCst) {
            dux_core::logger::debug(&format!(
                "changed-files compute for session {session_id} \
                 abandoned during shutdown; not recording an error"
            ));
            return;
        }
        if lock(&self.read_failures).failed(session_id.to_string(), "timed out") {
            dux_core::logger::error(&format!(
                "changed-files compute for session {session_id} timed out \
                 after {PER_SESSION_TIMEOUT:?}; recording an error"
            ));
        }
        let rev = self.engine.next_changes_rev(session_id.to_string()).await;
        let generation = self.invalidation_of(session_id);
        // `Failure::Timeout`: this timeout races a freshly elected owner whose
        // good `Cached::Ok` carries a lower rev, which this error must not overwrite.
        self.store_err(session_id, rev, generation, Failure::Timeout);
    }

    fn log_existence_timeout(&self, session_id: &str) {
        if lock(&self.existence_timeouts).failed(session_id.to_string(), "timed out") {
            dux_core::logger::warn(&format!(
                "working-copy existence check for session {session_id} \
                 timed out after {PER_SESSION_TIMEOUT:?}"
            ));
        }
    }

    fn has_cached_err(&self, session_id: &str) -> bool {
        matches!(lock(&self.cache).get(session_id), Some(Cached::Err { .. }))
    }

    /// The poll loop body: pick a cadence from `has_active_processes`, sleep,
    /// recompute every interested session, then grace-evict entries that lost all interest.
    async fn poll_loop(weak: Weak<Self>) {
        let mut timings_rx = match weak.upgrade() {
            Some(svc) => svc.timings_tx.subscribe(),
            None => return,
        };
        loop {
            let cadence = match weak.upgrade() {
                Some(svc) => {
                    let timings = *timings_rx.borrow_and_update();
                    if svc.engine.has_active_processes() {
                        timings.active
                    } else {
                        timings.idle
                    }
                }
                None => return,
            };
            tokio::select! {
                () = tokio::time::sleep(cadence) => {}
                res = timings_rx.changed() => {
                    if res.is_err() {
                        return;
                    }
                    continue;
                }
            }

            let Some(svc) = weak.upgrade() else {
                return;
            };
            // The engine thread is in its shutdown grace wait and answers no round-trips,
            // so a compute now would only block to `PER_SESSION_TIMEOUT`; returning stops us.
            if svc.engine.shutdown_flag().load(Ordering::SeqCst) {
                return;
            }
            let sessions = svc.bus.interested_sessions();
            if !sessions.is_empty() {
                futures_util::stream::iter(sessions)
                    .for_each_concurrent(POLL_FANOUT, |id| {
                        let svc = Arc::clone(&svc);
                        async move {
                            let id_for_err = id.clone();
                            if tokio::time::timeout(
                                PER_SESSION_TIMEOUT,
                                svc.compute_cached(id, Read::Poll),
                            )
                            .await
                            .is_err()
                            {
                                svc.record_poll_timeout(&id_for_err).await;
                            }
                        }
                    })
                    .await;
            }
            svc.evict_uninterested();
        }
    }

    /// Evict cache entries for sessions that have had zero interest for longer than
    /// [`EVICT_GRACE`]; a deleted session loses its last subscriber and ages out here.
    fn evict_uninterested(&self) {
        let interested: HashSet<String> = self.bus.interested_sessions().into_iter().collect();
        let now = Instant::now();
        let mut since = lock(&self.uninterested_since);
        let mut cache = lock(&self.cache);
        let keys: Vec<String> = cache.keys().cloned().collect();
        for key in keys {
            if interested.contains(&key) {
                since.remove(&key);
                continue;
            }
            let first = *since.entry(key.clone()).or_insert(now);
            if now.duration_since(first) >= EVICT_GRACE {
                lock(&self.read_failures).recovered(&key);
                lock(&self.existence_timeouts).recovered(&key);
                cache.remove(&key);
                since.remove(&key);
            }
        }
        // Drop grace timers for sessions whose cache entry is already gone.
        since.retain(|k, _| cache.contains_key(k));
    }

    /// Serve the cached changed files, computing under single-flight on a miss. An absent entry
    /// is a 404, or a raced eviction that is retried once.
    pub(crate) async fn get(
        self: &Arc<Self>,
        session_id: &str,
    ) -> Result<ChangesResponse, GitError> {
        if let Some(result) = self.read_fresh(session_id) {
            return result;
        }
        self.compute_cached(session_id.to_string(), Read::Request)
            .await;
        if let Some(result) = self.read_cached(session_id) {
            return result;
        }
        // No entry after the compute. An unknown session (no worktree) is a 404; a real
        // session whose entry raced with an evict is retried once.
        match self.engine.session_worktree(session_id.to_string()).await {
            Ok(Some(_)) => {}
            Ok(None) => return Err(GitError::SessionNotFound),
            Err(unanswered) => return Err(GitError::Unanswered(unanswered)),
        }
        // Known session whose entry was evicted between the compute and the read:
        // recompute once and serve that.
        self.compute_cached(session_id.to_string(), Read::Request)
            .await;
        match self.read_cached(session_id) {
            Some(result) => result,
            // Still nothing: it vanished during the retry, so treat it as gone so the
            // client stops polling it.
            None => Err(GitError::SessionNotFound),
        }
    }

    /// Read the current cache entry (regardless of error TTL or freshness),
    /// projecting it to the HTTP result. `None` means there is no entry at all.
    fn read_cached(&self, session_id: &str) -> Option<Result<ChangesResponse, GitError>> {
        let cache = lock(&self.cache);
        cache.get(session_id).map(project)
    }

    /// Return a cached result if it is fresh: stamped at its session's current invalidation
    /// generation or newer and, for an `Err`, within [`ERROR_TTL`]; `None` means compute.
    fn read_fresh(&self, session_id: &str) -> Option<Result<ChangesResponse, GitError>> {
        let current = self.invalidation_of(session_id);
        let cache = lock(&self.cache);
        match cache.get(session_id) {
            Some(entry @ Cached::Ok { generation, .. }) if *generation >= current => {
                Some(project(entry))
            }
            Some(entry @ Cached::Err { generation, at, .. })
                if *generation >= current && at.elapsed() < ERROR_TTL =>
            {
                Some(project(entry))
            }
            _ => None,
        }
    }

    /// Session `session_id`'s current invalidation generation.
    fn invalidation_of(&self, session_id: &str) -> u64 {
        lock(&self.invalidations)
            .get(session_id)
            .copied()
            .unwrap_or(0)
    }

    /// The session's cached listing as model rows, or `None` when nothing successful is
    /// cached; a folder the pane can expand is validated against it without another full status.
    pub(crate) fn cached_listing(
        &self,
        session_id: &str,
    ) -> Option<(Vec<ChangedFile>, Vec<ChangedFile>)> {
        let current = self.invalidation_of(session_id);
        let cache = lock(&self.cache);
        match cache.get(session_id) {
            Some(Cached::Ok {
                prev, generation, ..
            }) if *generation >= current => Some((
                prev.0.iter().map(model_from_view).collect(),
                prev.1.iter().map(model_from_view).collect(),
            )),
            _ => None,
        }
    }

    /// Record a full listing read outside the cache (see `fresh_validation_reads`);
    /// nothing outside tests.
    #[cfg_attr(
        not(test),
        expect(
            clippy::unused_self,
            reason = "the counter this bumps exists only in test builds"
        )
    )]
    pub(crate) fn note_fresh_validation_read(&self) {
        #[cfg(test)]
        self.fresh_validation_reads.fetch_add(1, Ordering::SeqCst);
    }

    /// How many full listings were read outside the cache to validate a folder
    /// request. Read by tests only.
    #[cfg(test)]
    pub(crate) fn fresh_validation_reads(&self) -> usize {
        self.fresh_validation_reads.load(Ordering::SeqCst)
    }

    /// Mark a session's cached lists stale and trigger a fresh compute and emit. The entry
    /// stays: never served as current, but compared against and served stale if the compute fails.
    pub(crate) fn invalidate(self: &Arc<Self>, session_id: String) {
        // Bumped first: an in-flight compute that already read the pre-mutation filesystem
        // still stores under the older stamp, and requiring this newer one makes the
        // recompute below re-elect instead of waiting on it and serving pre-mutation files.
        *lock(&self.invalidations)
            .entry(session_id.clone())
            .or_insert(0) += 1;
        let svc = Arc::clone(self);
        tokio::spawn(async move {
            svc.compute_cached(session_id, Read::Invalidate).await;
        });
    }

    /// The cached `rev` for a session, used to stamp the synthetic `session.changes`
    /// frame the `/ws/events` catch-ups send; `None` for a cold cache, read as a force-refetch.
    pub(crate) fn peek_rev(&self, session_id: &str) -> Option<u64> {
        let cache = lock(&self.cache);
        match cache.get(session_id) {
            Some(Cached::Ok { rev, .. } | Cached::Err { rev, .. }) => Some(*rev),
            None => None,
        }
    }

    /// Session `session_id`'s current invalidation generation. Test-only: a route that
    /// must invalidate the cache has no other observable proof it did.
    #[cfg(test)]
    pub(crate) fn invalidation_generation(&self, session_id: &str) -> u64 {
        self.invalidation_of(session_id)
    }

    /// Shorten how long a request read waits for its turn. Test-only.
    #[cfg(test)]
    pub(crate) fn set_request_turn_wait(&self, wait: Duration) {
        *lock(&self.request_turn_wait) = wait;
    }

    /// Override the poll and existence-check cadences on a live service. Test-only.
    #[cfg(test)]
    pub(crate) fn set_poll_timings(&self, timings: PollTimings) {
        let _ = self.timings_tx.send(timings);
    }

    /// How long a [`Read::Request`] waits for its turn.
    fn request_turn_wait(&self) -> Duration {
        *lock(&self.request_turn_wait)
    }

    /// Seed the cache with a known `rev` for `session_id`. Test-only: lets server-level
    /// tests assert subscribe catch-up without a git repo or a real poller compute.
    #[cfg(test)]
    pub(crate) fn seed_rev_for_test(&self, session_id: &str, rev: u64) {
        let mut cache = lock(&self.cache);
        cache.insert(
            session_id.to_string(),
            Cached::Ok {
                rev,
                generation: 0,
                kind: ListingKind::Git,
                prev: (vec![], vec![]),
            },
        );
    }

    /// Single-flight wrapper around [`Self::compute`]. Exactly one compute runs per session
    /// at a time; late callers wait and re-read, re-electing if the owner was cancelled.
    async fn compute_cached(self: &Arc<Self>, session_id: String, read: Read) {
        // The minimum invalidation generation this call must see in the cache before
        // accepting another compute's result, captured once at entry, after any bump.
        let required_gen = self.invalidation_of(&session_id);
        loop {
            enum Role {
                Owner(watch::Sender<bool>),
                Waiter(watch::Receiver<bool>),
            }
            let role = {
                let mut inflight = lock(&self.inflight);
                if let Some(rx) = inflight.get(&session_id) {
                    #[cfg(test)]
                    self.waiters_joined.fetch_add(1, Ordering::SeqCst);
                    Role::Waiter(rx.clone())
                } else {
                    let (tx, rx) = watch::channel(false);
                    inflight.insert(session_id.clone(), rx);
                    Role::Owner(tx)
                }
            };
            match role {
                Role::Owner(tx) => {
                    self.run_owned_compute(&session_id, tx, read).await;
                    return;
                }
                Role::Waiter(mut rx) => {
                    // Wait for the owner to finish, then read the cache.
                    let _ = rx.wait_for(|done| *done).await;
                    let fresh_enough = {
                        let cache = lock(&self.cache);
                        match cache.get(&session_id) {
                            // Accept only an entry stamped at our required generation or newer;
                            // an older stamp means the owner read the pre-mutation filesystem.
                            Some(entry) => entry.generation() >= required_gen,
                            None => false,
                        }
                    };
                    if fresh_enough {
                        return;
                    }
                    // The owner was cancelled before storing, skipped a busy lane, or stored a
                    // snapshot older than our required generation, so re-elect a new owner.
                }
            }
        }
    }

    /// Run the compute as the single-flight owner. A drop guard clears the inflight slot
    /// and wakes waiters on every exit path (success, error, or cancellation at an `.await`).
    async fn run_owned_compute(
        self: &Arc<Self>,
        session_id: &str,
        tx: watch::Sender<bool>,
        read: Read,
    ) {
        struct InflightGuard<'a> {
            inflight: &'a Mutex<HashMap<String, watch::Receiver<bool>>>,
            id: String,
            tx: watch::Sender<bool>,
        }
        impl Drop for InflightGuard<'_> {
            fn drop(&mut self) {
                self.inflight
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner)
                    .remove(&self.id);
                // Wake any waiters (they re-check the cache).
                let _ = self.tx.send(true);
            }
        }
        let _guard = InflightGuard {
            inflight: &self.inflight,
            id: session_id.to_string(),
            tx,
        };

        self.compute(session_id, read).await;
    }

    /// The two-stage compute: resolve the worktree on the async thread, then run
    /// `git status` in `spawn_blocking`, storing the result and emitting on a change.
    async fn compute(self: &Arc<Self>, session_id: &str, read: Read) {
        // Stamp this compute with the invalidation generation observed at its start,
        // before any filesystem read, so a pre-mutation result is recognizably older.
        let generation = self.invalidation_of(session_id);

        // An unknown session leaves no cache entry, so `get` can tell a 404 from a real git
        // error. A dux-created standalone folder with no repository reads its top level lazily;
        // every other non-repository folder stores an empty success.
        let Ok(Some(access)) = self.engine.session_git_access(session_id.to_string()).await else {
            return;
        };
        if access.lists_plain_folder() {
            if matches!(read, Read::Poll | Read::Invalidate)
                && !self
                    .bus
                    .has_interest(&crate::event_bus::changes_topic(session_id))
            {
                return;
            }
            self.compute_count.fetch_add(1, Ordering::SeqCst);
            self.compute_plain_folder(
                session_id,
                generation,
                access.directory().to_path_buf(),
                read,
            )
            .await;
            return;
        }
        self.compute_count.fetch_add(1, Ordering::SeqCst);
        if !access.changes_panel_works() {
            self.store_ok_and_maybe_emit(
                session_id,
                generation,
                ListingKind::Quiet,
                Vec::new(),
                Vec::new(),
            )
            .await;
            return;
        }
        let worktree = access.directory().to_path_buf();
        let check = access.folder_check().cloned();

        // The git work, off the reactor, in the worktree's lane: a poll that finds the lane
        // busy reads and stores nothing, and a failure's text has the worktree path redacted.
        let wt = worktree;
        let request_wait = self.request_turn_wait();
        let computed = tokio::task::spawn_blocking(move || {
            // git walks up from a folder that is no longer what the verdict says, and
            // would list the changes of whatever checkout holds it: a failed read, while
            // the check reports the verdict it found.
            if let Some(Err(refused)) = check.map(|check| check.confirm("list the changes")) {
                return Some(Err(anyhow::Error::new(refused)));
            }
            let listed = match read {
                Read::Poll => dux_core::changes_lane::poll_changed_files(&wt),
                Read::Request | Read::Invalidate => Some(
                    dux_core::changes_lane::request_changed_files_within(&wt, request_wait),
                ),
            };
            listed.map(|result| {
                result.map(|(staged, unstaged)| {
                    (stamped_views(&staged, &wt), stamped_views(&unstaged, &wt))
                })
            })
        })
        .await;

        match computed {
            Ok(None) => {}
            Ok(Some(Ok((staged, unstaged)))) => {
                lock(&self.read_failures).recovered(&session_id.to_string());
                self.store_ok_and_maybe_emit(
                    session_id,
                    generation,
                    ListingKind::Git,
                    staged,
                    unstaged,
                )
                .await;
            }
            Ok(Some(Err(e))) => {
                let rev = self.engine.next_changes_rev(session_id.to_string()).await;
                // A folder git refused to read is no failure: its sentence is the answer.
                let failure =
                    if let Some(refused) = e.downcast_ref::<dux_core::engine::FolderRefused>() {
                        Failure::Refused(refused.prose().clone())
                    } else {
                        let message = dux_core::format_whole!("{e:#}");
                        if lock(&self.read_failures).failed(session_id.to_string(), &message) {
                            dux_core::logger::error(&format!(
                                "changed-files compute failed for session {session_id}: {message}"
                            ));
                        }
                        Failure::Real
                    };
                // The warning both surfaces show carries no git text; the whole chain is in
                // dux.log. A genuine failure must replace a now-stale success.
                let _ = self.store_err(session_id, rev, generation, failure);
            }
            Err(join_err) => {
                let rev = self.engine.next_changes_rev(session_id.to_string()).await;
                dux_core::logger::error(&format!(
                    "changed-files compute task failed for session {session_id}: {join_err}"
                ));
                let _ = self.store_err(session_id, rev, generation, Failure::Real);
            }
        }
    }

    /// Shared line-count cache for plain-folder subfolder listings.
    pub(crate) fn plain_folder_cache(&self) -> Arc<dux_core::plain_folder::LineCountCache> {
        Arc::clone(&self.plain_folder_cache)
    }

    /// Read the top level of a dux-created non-repo folder off the reactor.
    async fn compute_plain_folder(
        self: &Arc<Self>,
        session_id: &str,
        generation: u64,
        folder: std::path::PathBuf,
        read: Read,
    ) {
        let max_bytes = self
            .engine
            .live_limits()
            .plain_folder_line_count_max_bytes();
        let cache = Arc::clone(&self.plain_folder_cache);
        let listed = tokio::task::spawn_blocking(move || {
            dux_core::plain_folder::list_level_cached(&folder, "", max_bytes, Some(&cache))
                .map(|raw| stamped_views(&raw, &folder))
        })
        .await;
        match listed {
            Ok(Ok(unstaged)) => {
                lock(&self.read_failures).recovered(&session_id.to_string());
                let emitted = self
                    .store_ok_and_maybe_emit(
                        session_id,
                        generation,
                        ListingKind::PlainFolder,
                        Vec::new(),
                        unstaged,
                    )
                    .await;
                if read == Read::Poll && !emitted {
                    self.bus.emit(Event::Resource {
                        event: "session.changes.tick".to_string(),
                        id: Some(session_id.to_string()),
                        rev: None,
                        owner: None,
                        epoch: None,
                        device: None,
                    });
                }
            }
            Ok(Err(
                dux_core::plain_folder::PlainFolderListError::NotFound
                | dux_core::plain_folder::PlainFolderListError::NotADirectory,
            )) => {
                self.store_ok_and_maybe_emit(
                    session_id,
                    generation,
                    ListingKind::Quiet,
                    Vec::new(),
                    Vec::new(),
                )
                .await;
            }
            Ok(Err(err)) => {
                let rev = self.engine.next_changes_rev(session_id.to_string()).await;
                let message = dux_core::format_whole!("{err}");
                if lock(&self.read_failures).failed(session_id.to_string(), &message) {
                    dux_core::logger::error(&format!(
                        "plain-folder read failed for session {session_id}: {message}"
                    ));
                }
                let _ = self.store_err(session_id, rev, generation, Failure::Real);
            }
            Err(join_err) => {
                let rev = self.engine.next_changes_rev(session_id.to_string()).await;
                dux_core::logger::error(&format!(
                    "plain-folder read task failed for session {session_id}: {join_err}"
                ));
                let _ = self.store_err(session_id, rev, generation, Failure::Real);
            }
        }
    }

    /// Store a successful compute and emit `session.changes` if the lists changed (or the
    /// session is recovering from a cached error); returns whether an event was emitted.
    async fn store_ok_and_maybe_emit(
        self: &Arc<Self>,
        session_id: &str,
        generation: u64,
        kind: ListingKind,
        staged: Vec<ChangedFileView>,
        unstaged: Vec<ChangedFileView>,
    ) -> bool {
        let next = (staged, unstaged);

        // Decide whether anything changed, under the lock.
        let changed = {
            let cache = lock(&self.cache);
            match cache.get(session_id) {
                Some(Cached::Ok {
                    kind: prev_kind,
                    prev,
                    ..
                }) => *prev_kind != kind || prev != &next,
                // Recovering from a cached error always counts as a change.
                Some(Cached::Err { .. }) | None => true,
            }
        };

        // A clean success resets the error streak and (only if a warning was shown)
        // withdraws it, quietly.
        self.reset_error_streak(session_id);

        if !changed {
            // The rows are as they were, so no `rev` and no emit, but the entry is now current
            // as of this compute's stamp; only ever raised, so a slower completion cannot undo it.
            let mut cache = lock(&self.cache);
            if let Some(Cached::Ok {
                generation: stored, ..
            }) = cache.get_mut(session_id)
            {
                *stored = (*stored).max(generation);
            }
            return false;
        }

        let rev = self.engine.next_changes_rev(session_id.to_string()).await;
        // A rev of 0 is the engine-gone fallback (logged in `next_changes_rev`); emitting
        // `session.changes` with it would only trigger redundant client refetches.
        if rev == 0 {
            return false;
        }

        // Store conditionally, keeping the higher rev, and emit only when we stored, so a
        // slow compute that lost the race does not signal what the newer compute announced.
        let stored = {
            let mut cache = lock(&self.cache);
            let should_store = match cache.get(session_id) {
                Some(Cached::Ok { rev: existing, .. } | Cached::Err { rev: existing, .. }) => {
                    rev >= *existing
                }
                None => true,
            };
            if should_store {
                cache.insert(
                    session_id.to_string(),
                    Cached::Ok {
                        rev,
                        generation,
                        kind,
                        prev: next,
                    },
                );
            }
            should_store
        };

        if stored {
            self.bus.emit(Event::Resource {
                event: "session.changes".to_string(),
                id: Some(session_id.to_string()),
                rev: Some(rev),
                owner: None,
                epoch: None,
                device: None,
            });
        }
        stored
    }

    /// Store a cached error and escalate to a keyed `Warning` after a streak.
    ///
    /// `Failure::Timeout` never overwrites a concurrent success, so a giving-up timeout
    /// cannot surface a spurious 503; the answer says whether the failure was reported.
    fn store_err(
        self: &Arc<Self>,
        session_id: &str,
        rev: u64,
        generation: u64,
        failure: Failure,
    ) -> bool {
        let clobber_ok = failure != Failure::Timeout;
        let current = self.invalidation_of(session_id);
        let stored = {
            let mut cache = lock(&self.cache);
            // Keep the higher rev (a stale error must not clobber a newer entry),
            // and, unless `clobber_ok`, never overwrite a concurrent success.
            let should_store = match cache.get(session_id) {
                Some(Cached::Ok { rev: existing, .. }) => clobber_ok && rev >= *existing,
                Some(Cached::Err { rev: existing, .. }) => rev >= *existing,
                None => true,
            };
            if should_store {
                // A listing a change made stale, whose fresh read failed, is still what
                // the pane is owed in place of a 503; a success replaces both.
                let previous = match cache.remove(session_id) {
                    Some(Cached::Ok {
                        rev: kept,
                        generation: stamped,
                        kind: _,
                        prev,
                    }) if stamped < current => {
                        // Said once, when the stale listing first stands in; the failures
                        // after it carry it on quietly.
                        dux_core::logger::warn(&format!(
                            "changed-files read for session {session_id} failed after a \
                             change; serving the listing from before the change, marked \
                             stale, until a read succeeds"
                        ));
                        Some((kept, prev))
                    }
                    Some(Cached::Err { previous, .. }) => previous,
                    _ => None,
                };
                let refused = match failure {
                    Failure::Refused(refused) => Some(refused),
                    Failure::Real | Failure::Timeout => None,
                };
                cache.insert(
                    session_id.to_string(),
                    Cached::Err {
                        rev,
                        generation,
                        at: Instant::now(),
                        previous,
                        refused,
                    },
                );
            }
            should_store
        };

        // A timeout that declined to clobber a concurrent success recorded nothing and does
        // not escalate the streak; a real error always does, whatever won the store race.
        if !stored && !clobber_ok {
            return false;
        }

        // The streak, threshold and sentence belong to the engine, which the terminal UI's
        // poller feeds too: one failing repository must not produce two different screens.
        let engine = self.engine.clone();
        let session_id = session_id.to_string();
        tokio::spawn(async move {
            engine
                .note_changed_files_outcome(
                    session_id,
                    dux_core::changes_status::ReadOutcome::Failed,
                )
                .await;
        });
        true
    }

    /// Reset a session's error streak; withdraw the keyed warning only when one was
    /// actually emitted for this session, since a blip that never showed a warning has nothing to take down.
    fn reset_error_streak(self: &Arc<Self>, session_id: &str) {
        let engine = self.engine.clone();
        let session_id = session_id.to_string();
        tokio::spawn(async move {
            engine
                .note_changed_files_outcome(
                    session_id,
                    dux_core::changes_status::ReadOutcome::Succeeded,
                )
                .await;
        });
    }

    /// Total git computes run (test instrumentation for the single-flight test).
    #[cfg(test)]
    pub(crate) fn compute_count(&self) -> usize {
        self.compute_count.load(Ordering::SeqCst)
    }
}

/// A cache entry as the HTTP result: an error with a listing kept from before
/// a change serves that listing, stale.
fn project(entry: &Cached) -> Result<ChangesResponse, GitError> {
    match entry {
        Cached::Err {
            refused: Some(refused),
            ..
        } => Err(GitError::Refused(refused.clone())),
        Cached::Ok { rev, prev, .. }
        | Cached::Err {
            previous: Some((rev, prev)),
            ..
        } => Ok(ChangesResponse {
            rev: *rev,
            staged: prev.0.clone(),
            unstaged: prev.1.clone(),
        }),
        Cached::Err { previous: None, .. } => Err(GitError::Git),
    }
}

/// A file's modification time and size, as one token that differs when either does.
fn file_stamp(path: &std::path::Path) -> Option<String> {
    use std::os::unix::fs::MetadataExt;
    let meta = std::fs::metadata(path).ok()?;
    Some(format!(
        "{:x}.{:09x}:{:x}",
        meta.mtime(),
        meta.mtime_nsec(),
        meta.len()
    ))
}

/// `sorted_views` with each file row stamped from its file under `root`. Reads the
/// file system, so it runs off the reactor.
pub(crate) fn stamped_views(files: &[ChangedFile], root: &std::path::Path) -> Vec<ChangedFileView> {
    let mut views = sorted_views(files);
    for view in &mut views {
        if view.folder.is_none() {
            view.stamp = file_stamp(&root.join(&view.path));
        }
    }
    views
}

/// Project a `ChangedFile` to its wire view (the `from_file` projection in
/// dux-core is private, but every field of [`ChangedFileView`] is public).
fn view_from(f: &ChangedFile) -> ChangedFileView {
    ChangedFileView {
        status: f.status.clone(),
        path: f.path.clone(),
        additions: f.additions,
        deletions: f.deletions,
        stamp: None,
        binary: f.binary,
        diff_excluded: f.diff_excluded,
        renamed_from: f.renamed_from.clone(),
        folder: dux_core::viewmodel::FolderView::from_kind(&f.kind),
        non_utf8_name: f.non_utf8_name,
    }
}

/// A wire row back as a model row, with what validating a path needs: its
/// path, status and kind, a folder's counts and the repositories inside it.
fn model_from_view(view: &ChangedFileView) -> ChangedFile {
    use dux_core::model::{ChangedFileKind, FolderContents};
    use dux_core::viewmodel::FolderView;
    let kind = match &view.folder {
        None => ChangedFileKind::File,
        Some(FolderView::Symlink) => ChangedFileKind::Symlink,
        Some(FolderView::NestedRepository) => ChangedFileKind::NestedRepository,
        Some(FolderView::LinkedWorktree) => ChangedFileKind::LinkedWorktree,
        Some(FolderView::Directory {
            file_count: None,
            fingerprint,
            ..
        }) => ChangedFileKind::LazyDirectory {
            fingerprint: fingerprint
                .as_deref()
                .and_then(|hex| u64::from_str_radix(hex, 16).ok()),
        },
        Some(FolderView::Directory {
            file_count: Some(file_count),
            nested_repositories,
            linked_worktrees,
            fingerprint,
            nested_repositories_not_staged,
            linked_worktrees_not_staged,
            bare_repositories,
            files_in_bare_repositories,
            repositories_inside,
        }) => ChangedFileKind::Directory(FolderContents {
            file_count: *file_count,
            nested_repositories: *nested_repositories,
            linked_worktrees: *linked_worktrees,
            fingerprint: fingerprint
                .as_deref()
                .and_then(|hex| u64::from_str_radix(hex, 16).ok()),
            repositories_not_staged: *nested_repositories_not_staged,
            worktrees_not_staged: *linked_worktrees_not_staged,
            bare_repositories: bare_repositories.clone(),
            files_in_bare_repositories: *files_in_bare_repositories,
            repositories_inside: repositories_inside.clone(),
        }),
    };
    ChangedFile {
        status: view.status.clone(),
        path: view.path.clone(),
        additions: view.additions,
        deletions: view.deletions,
        binary: view.binary,
        diff_excluded: view.diff_excluded,
        renamed_from: view.renamed_from.clone(),
        kind,
        non_utf8_name: view.non_utf8_name,
    }
}

pub(crate) fn sorted_views(files: &[ChangedFile]) -> Vec<ChangedFileView> {
    let mut views: Vec<ChangedFileView> = files.iter().map(view_from).collect();
    views.sort_by(|a, b| {
        (a.path.as_str(), a.status.as_str()).cmp(&(b.path.as_str(), b.status.as_str()))
    });
    views
}

#[cfg(test)]
mod tests {
    use super::*;
    use dux_core::config::ProjectConfig;
    use dux_core::storage::SessionStore;

    fn now() -> chrono::DateTime<chrono::Utc> {
        chrono::Utc::now()
    }

    fn changed(path: &str, status: &str, renamed_from: Option<&str>) -> ChangedFile {
        ChangedFile {
            status: status.to_string(),
            path: path.to_string(),
            additions: 0,
            deletions: 0,
            binary: false,
            diff_excluded: false,
            renamed_from: renamed_from.map(str::to_string),
            kind: dux_core::model::ChangedFileKind::File,
            non_utf8_name: false,
        }
    }

    #[test]
    fn a_rename_view_carries_the_path_it_came_from() {
        let views = sorted_views(&[changed("docs/new.txt", "R", Some("src/old.txt"))]);

        assert_eq!(views[0].renamed_from.as_deref(), Some("src/old.txt"));
        let json = serde_json::to_string(&views[0]).unwrap();
        assert!(json.contains("\"renamed_from\":\"src/old.txt\""), "{json}");
    }

    /// A countless row says WHY it has no counts: git calls it binary, or the
    /// repository excludes it from diffs. The browser renders the two
    /// differently, so both facts travel and neither is inferred from the
    /// other.
    #[test]
    fn a_diff_excluded_file_travels_as_its_own_fact() {
        let mut file = changed("locked.txt", "M", None);
        file.diff_excluded = true;

        let views = sorted_views(&[file]);

        assert!(views[0].diff_excluded);
        assert!(!views[0].binary);
        let json = serde_json::to_string(&views[0]).unwrap();
        assert!(json.contains("\"diff_excluded\":true"), "{json}");
        assert!(json.contains("\"binary\":false"), "{json}");
    }

    fn set_mtime(path: &std::path::Path, seconds: u64) {
        let when = std::time::UNIX_EPOCH + Duration::from_secs(seconds);
        std::fs::File::options()
            .write(true)
            .open(path)
            .unwrap()
            .set_modified(when)
            .unwrap();
    }

    /// An edit that keeps a file's status and line counts is told apart only by
    /// the stamp, and the stamp must move when the bytes or the time do.
    #[test]
    fn a_file_row_stamp_moves_when_the_file_is_rewritten_with_the_same_counts() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("a.txt");
        let rows = || stamped_views(&[changed("a.txt", "M", None)], dir.path());

        std::fs::write(&file, "one\n").unwrap();
        set_mtime(&file, 1_000);
        let before = rows();
        assert!(before[0].stamp.is_some(), "{before:?}");
        assert_eq!(before, rows(), "an unchanged file reads the same twice");

        std::fs::write(&file, "two\n").unwrap();
        set_mtime(&file, 2_000);
        let after = rows();
        assert_ne!(before[0].stamp, after[0].stamp);
    }

    #[test]
    fn a_folder_row_and_a_missing_file_carry_no_stamp() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::create_dir(dir.path().join("dist")).unwrap();
        let mut folder = changed("dist", "?", None);
        folder.kind = dux_core::model::ChangedFileKind::directory(1);

        let views = stamped_views(&[folder, changed("gone.txt", "D", None)], dir.path());

        assert!(views.iter().all(|view| view.stamp.is_none()), "{views:?}");
        let json = serde_json::to_string(&views).unwrap();
        assert!(!json.contains("stamp"), "{json}");
    }

    #[test]
    fn an_ordinary_change_serializes_without_the_rename_field() {
        let views = sorted_views(&[changed("notes.md", "M", None)]);

        let json = serde_json::to_string(&views[0]).unwrap();
        assert!(!json.contains("renamed_from"), "{json}");
        // Nor any folder fields: a client that predates folding reads a file
        // row exactly as it always did.
        assert!(!json.contains("kind"), "{json}");
        assert!(!json.contains("file_count"), "{json}");
    }

    /// A folded folder travels as its bare path plus what it stands for, so a
    /// browser can draw the trailing slash and the count.
    #[test]
    fn a_folder_row_travels_with_its_kind_and_file_count() {
        let mut folder = changed("node_modules", "?", None);
        folder.kind = dux_core::model::ChangedFileKind::directory(28_747);
        let mut nested = changed("vendor/lib", "?", None);
        nested.kind = dux_core::model::ChangedFileKind::NestedRepository;

        let views = sorted_views(&[folder, nested]);

        let json = serde_json::to_value(&views).unwrap();
        assert_eq!(json[0]["path"], "node_modules");
        assert_eq!(json[0]["kind"], "directory");
        assert_eq!(json[0]["file_count"], 28_747);
        assert_eq!(json[1]["path"], "vendor/lib");
        assert_eq!(json[1]["kind"], "nested_repository");
        assert!(json[1].get("file_count").is_none(), "{json}");
        // Nothing to say is said by leaving the field out.
        assert!(json[0].get("nested_repositories").is_none(), "{json}");
        assert!(json[0].get("fingerprint").is_none(), "{json}");
    }

    /// The nested repositories inside a folder and its fingerprint travel too,
    /// the fingerprint as hex text because a JavaScript number cannot hold it.
    #[test]
    fn a_folder_row_carries_its_nested_repositories_and_fingerprint() {
        let mut folder = changed("vendor", "?", None);
        folder.kind =
            dux_core::model::ChangedFileKind::Directory(dux_core::model::FolderContents {
                file_count: 3,
                nested_repositories: 1,
                linked_worktrees: 2,
                fingerprint: Some(u64::MAX - 1),
                repositories_not_staged: 4,
                worktrees_not_staged: 5,
                bare_repositories: vec!["vendor/fixture.git".to_string()],
                files_in_bare_repositories: 2,
                repositories_inside: vec!["vendor/lib".to_string()],
            });

        let json = serde_json::to_value(sorted_views(&[folder])).unwrap();

        assert_eq!(json[0]["file_count"], 3);
        assert_eq!(json[0]["nested_repositories"], 1);
        assert_eq!(json[0]["nested_repositories_not_staged"], 4);
        assert_eq!(json[0]["linked_worktrees_not_staged"], 5);
        assert_eq!(
            json[0]["bare_repositories"],
            serde_json::json!(["vendor/fixture.git"])
        );
        assert_eq!(json[0]["files_in_bare_repositories"], 2);
        assert_eq!(
            json[0]["repositories_inside"],
            serde_json::json!(["vendor/lib"])
        );
        assert_eq!(json[0]["linked_worktrees"], 2);
        assert_eq!(json[0]["fingerprint"], "fffffffffffffffe");
    }

    fn sample_session(id: &str, worktree: &str) -> dux_core::model::AgentSession {
        let n = now();
        dux_core::model::AgentSession {
            id: id.to_string(),
            slot_tab_id: format!("{id}-slot"),
            provider: dux_core::model::ProviderKind::new("claude"),
            title: None,
            started_providers: Vec::new(),
            desired_running: true,
            auto_reopen_enabled: false,
            status: dux_core::model::SessionStatus::Detached,
            created_at: n,
            updated_at: n,
            last_focused_tab: None,
            workspace: dux_core::model::AgentWorkspace::Managed(
                dux_core::model::ManagedWorkspace {
                    project_id: "p1".to_string(),
                    project_path: None,
                    source_branch: "main".to_string(),
                    branch_name: "feat".to_string(),
                    initial_branch: "feat".to_string(),
                    branch_provenance: dux_core::model::BranchProvenance::CreatedByDux,
                    worktree_path: worktree.to_string(),
                },
            ),
        }
    }

    fn run_git(cwd: &std::path::Path, args: &[&str]) {
        let ok = dux_core::test_git::fixture_git()
            .args(args)
            .current_dir(cwd)
            .status()
            .expect("spawn git")
            .success();
        assert!(ok, "git {args:?} failed");
    }

    /// Build an engine handle whose session `s1` points at a real git repo with an
    /// uncommitted edit, plus the `EventBus`. Returns the worktree root too.
    fn boot() -> (
        EngineHandle,
        Arc<EventBus>,
        dux_core::test_scratch::ScratchDir,
        std::path::PathBuf,
    ) {
        let tmp = dux_core::test_scratch::ScratchDir::new();
        let root = tmp.path().to_path_buf();
        // The git repo lives in its OWN subdir, separate from the dux runtime files
        // (sessions.sqlite3 + WAL, config.toml, dux.lock) at `root`, so those never
        // show up as untracked changes and make `changed_files` nondeterministic.
        let wt = root.join("wt");
        std::fs::create_dir_all(&wt).unwrap();
        run_git(&wt, &["init", "-q", "-b", "main"]);
        run_git(&wt, &["config", "user.email", "t@example.com"]);
        run_git(&wt, &["config", "user.name", "t"]);
        std::fs::write(wt.join("f.txt"), "line1\nline2\n").unwrap();
        run_git(&wt, &["add", "f.txt"]);
        run_git(&wt, &["commit", "-q", "-m", "init"]);
        // Uncommitted edit so there is an unstaged change.
        std::fs::write(wt.join("f.txt"), "line1\nCHANGED\n").unwrap();

        // A second worktree dir that is NOT a git repo, so its `changed_files`
        // compute fails, which deterministically exercises the cached-error path
        // (an unknown session no longer caches an error; it 404s).
        let wt_err = root.join("wt_err");
        std::fs::create_dir_all(&wt_err).unwrap();

        let paths = crate::test_support::test_paths(&root);
        std::fs::create_dir_all(&paths.worktrees_root).unwrap();
        {
            let store = SessionStore::open(&paths.sessions_db_path).unwrap();
            store
                .upsert_project(&ProjectConfig {
                    id: "p1".to_string(),
                    path: root.to_string_lossy().into_owned(),
                    name: Some("p1".to_string()),
                    default_provider: None,
                    leading_branch: None,
                    auto_reopen_agents: None,
                    startup_command: None,
                    env: std::collections::BTreeMap::new(),
                })
                .unwrap();
            store
                .create_session(&sample_session("s1", wt.to_string_lossy().as_ref()))
                .unwrap();
            store
                .create_session(&sample_session("s_err", wt_err.to_string_lossy().as_ref()))
                .unwrap();
        }
        let engine = crate::test_support::bootstrap_test_engine(&paths).unwrap();
        let handle = crate::test_support::spawn_test_engine(engine, &tmp);
        (handle, Arc::new(EventBus::new()), tmp, wt)
    }

    /// An engine whose session `s1` points at an EXISTING worktree, for the
    /// measurement below: the repository is built once outside the test so the
    /// before and after numbers are taken against the very same files.
    fn boot_session_at(
        worktree: &std::path::Path,
    ) -> (
        EngineHandle,
        Arc<EventBus>,
        dux_core::test_scratch::ScratchDir,
    ) {
        let tmp = dux_core::test_scratch::ScratchDir::new();
        let root = tmp.path().to_path_buf();
        let paths = crate::test_support::test_paths(&root);
        std::fs::create_dir_all(&paths.worktrees_root).unwrap();
        {
            let store = SessionStore::open(&paths.sessions_db_path).unwrap();
            store
                .upsert_project(&ProjectConfig {
                    id: "p1".to_string(),
                    path: root.to_string_lossy().into_owned(),
                    name: Some("p1".to_string()),
                    default_provider: None,
                    leading_branch: None,
                    auto_reopen_agents: None,
                    startup_command: None,
                    env: std::collections::BTreeMap::new(),
                })
                .unwrap();
            store
                .create_session(&sample_session("s1", worktree.to_string_lossy().as_ref()))
                .unwrap();
        }
        let engine = crate::test_support::bootstrap_test_engine(&paths).unwrap();
        let handle = crate::test_support::spawn_test_engine(engine, &tmp);
        (handle, Arc::new(EventBus::new()), tmp)
    }

    /// Measurement, not a check: run with `DUX_FOLD_BENCH_REPO` naming a
    /// prepared repository and `--ignored --nocapture`. Prints the wall time of
    /// the core listing and of a cold endpoint read, and the size of the JSON
    /// the endpoint would answer with, once per run.
    #[tokio::test(flavor = "multi_thread")]
    #[ignore = "measurement; needs DUX_FOLD_BENCH_REPO"]
    async fn measure_changes_listing_against_a_prepared_repository() {
        let Ok(repo) = std::env::var("DUX_FOLD_BENCH_REPO") else {
            eprintln!("DUX_FOLD_BENCH_REPO is not set; nothing measured");
            return;
        };
        let repo = std::path::PathBuf::from(repo);
        let (engine, bus, _tmp) = boot_session_at(&repo);
        for run in 1..=5 {
            let started = Instant::now();
            let (staged, unstaged) = dux_core::git::changed_files_for_display(&repo).unwrap();
            let core_ms = started.elapsed().as_secs_f64() * 1000.0;

            let svc = ChangesService::new(engine.clone(), Arc::clone(&bus));
            let started = Instant::now();
            let resp = svc
                .get("s1")
                .await
                .unwrap_or_else(|_| panic!("expected Ok"));
            let body = serde_json::to_vec(&serde_json::json!({
                "rev": resp.rev,
                "staged": resp.staged,
                "unstaged": resp.unstaged,
            }))
            .unwrap();
            let endpoint_ms = started.elapsed().as_secs_f64() * 1000.0;
            eprintln!(
                "run {run}: core listing {core_ms:.1} ms ({} staged + {} unstaged rows); \
                 endpoint {endpoint_ms:.1} ms, {} bytes of JSON",
                staged.len(),
                unstaged.len(),
                body.len()
            );

            // The folder count: the exact `ls-files` the listing runs for it,
            // and the record count over its answer.
            let started = Instant::now();
            let out = std::process::Command::new("git")
                .args([
                    "--literal-pathspecs",
                    "-C",
                    repo.to_string_lossy().as_ref(),
                    "ls-files",
                    "--others",
                    "--exclude-standard",
                    "--full-name",
                    "-z",
                ])
                .output()
                .unwrap();
            let counted = out
                .stdout
                .split(|b| *b == 0)
                .filter(|r| !r.is_empty())
                .count();
            let count_ms = started.elapsed().as_secs_f64() * 1000.0;

            // What fingerprinting every file would cost, which the listing does
            // not pay past its stat budget: one stat per untracked file.
            let started = Instant::now();
            for record in out.stdout.split(|b| *b == 0).filter(|r| !r.is_empty()) {
                let name = <std::ffi::OsStr as std::os::unix::ffi::OsStrExt>::from_bytes(record);
                let _ = std::fs::symlink_metadata(repo.join(name));
            }
            let stat_all_ms = started.elapsed().as_secs_f64() * 1000.0;
            eprintln!("run {run}: stat of every untracked file {stat_all_ms:.1} ms");

            // Expanding the folder: its first level, then one package inside.
            let started = Instant::now();
            let children = dux_core::git::changed_dir_children(
                &repo,
                "node_modules",
                dux_core::git::ChangesSide::Unstaged,
            )
            .unwrap();
            let expand_ms = started.elapsed().as_secs_f64() * 1000.0;
            let started = Instant::now();
            let grandchildren = dux_core::git::changed_dir_children(
                &repo,
                "node_modules/pkg0",
                dux_core::git::ChangesSide::Unstaged,
            )
            .unwrap();
            let expand_deeper_ms = started.elapsed().as_secs_f64() * 1000.0;
            eprintln!(
                "run {run}: folder count {count_ms:.1} ms ({counted} records); expand \
                 node_modules {expand_ms:.1} ms ({} rows), node_modules/pkg0 \
                 {expand_deeper_ms:.1} ms ({} rows)",
                children.len(),
                grandchildren.len()
            );
        }
    }

    #[tokio::test]
    async fn get_returns_unstaged_change_and_increments_rev() {
        let (engine, bus, _tmp, _root) = boot();
        let svc = ChangesService::new(engine, bus);

        let resp = svc
            .get("s1")
            .await
            .unwrap_or_else(|_| panic!("expected Ok"));
        assert!(
            resp.unstaged.iter().any(|f| f.path == "f.txt"),
            "expected f.txt unstaged change"
        );
        assert!(
            resp.rev >= 1,
            "rev should advance on the first detected change"
        );

        // A second get with no underlying change serves the cache: same rev, no
        // new compute beyond the cached read.
        let again = svc
            .get("s1")
            .await
            .unwrap_or_else(|_| panic!("expected Ok"));
        assert_eq!(again.rev, resp.rev, "rev must not advance without a change");
    }

    /// The read for a git worktree stamps its rows, and an edit that keeps the
    /// status and the counts moves only the stamp.
    #[tokio::test]
    async fn a_worktree_read_stamps_its_rows_and_an_edit_with_the_same_counts_moves_the_stamp() {
        let (engine, bus, _tmp, wt) = boot();
        let svc = ChangesService::new(engine, bus);
        let row = |resp: &ChangesResponse| {
            resp.unstaged
                .iter()
                .find(|f| f.path == "f.txt")
                .cloned()
                .expect("f.txt is unstaged")
        };

        let before = row(&svc
            .get("s1")
            .await
            .unwrap_or_else(|_| panic!("expected Ok")));
        assert!(before.stamp.is_some(), "{before:?}");

        std::fs::write(wt.join("f.txt"), "line1\nCHANGEX\n").unwrap();
        set_mtime(&wt.join("f.txt"), 2_000);
        svc.invalidate("s1".to_string());
        let after = row(&svc
            .get("s1")
            .await
            .unwrap_or_else(|_| panic!("expected Ok")));

        assert_eq!(
            (before.additions, before.deletions, &before.status),
            (after.additions, after.deletions, &after.status)
        );
        assert!(after.stamp.is_some(), "{after:?}");
        assert_ne!(before.stamp, after.stamp);
    }

    /// The read for a plain folder stamps its rows too.
    #[tokio::test]
    async fn a_plain_folder_read_stamps_its_rows() {
        let tmp = dux_core::test_scratch::ScratchDir::new();
        let root = tmp.path().to_path_buf();
        let paths = crate::test_support::test_paths(&root);
        let folder =
            dux_core::agent_folders::create_agent_folder(&root.join("agents"), "made").unwrap();
        std::fs::write(folder.path.join("notes.md"), "one\n").unwrap();
        {
            let store = SessionStore::open(&paths.sessions_db_path).unwrap();
            seed_plain_folder_session(&store, "made", &folder);
        }
        let engine = crate::test_support::bootstrap_test_engine(&paths).unwrap();
        let handle = crate::test_support::spawn_test_engine(engine, &tmp);
        let deadline = Instant::now() + Duration::from_secs(2);
        while Instant::now() < deadline {
            if folder_repo_status_wire(&handle, "made").await.as_deref() == Some("no_repo") {
                break;
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        let svc = ChangesService::new(handle, Arc::new(EventBus::new()));

        let resp = svc
            .get("made")
            .await
            .unwrap_or_else(|_| panic!("expected Ok"));

        let row = resp.unstaged.iter().find(|f| f.path == "notes.md");
        assert!(
            row.is_some_and(|f| f.stamp.is_some()),
            "{:?}",
            resp.unstaged
        );
    }

    /// One untracked dependency directory must not become one wire row PER
    /// FILE: a `node_modules` can be ~29k rows (3.9 MB of JSON measured in the
    /// preview, 19.7 MB at 150k files). The sweep folds a wholly untracked
    /// folder into one row that carries its file count, the way `git status`
    /// itself reports it.
    #[tokio::test]
    async fn huge_changes_repro_untracked_directory_rows_are_bounded() {
        let (engine, bus, _tmp, wt) = boot();
        let file_count = 5_000;
        for index in 0..file_count {
            let dir = wt.join("node_modules").join(format!("pkg{}", index / 50));
            std::fs::create_dir_all(&dir).unwrap();
            std::fs::write(dir.join(format!("f{index}.js")), "x\n").unwrap();
        }
        let svc = ChangesService::new(engine, bus);
        let resp = svc
            .get("s1")
            .await
            .unwrap_or_else(|_| panic!("expected Ok"));
        let rows = resp.staged.len() + resp.unstaged.len();
        let bytes = serde_json::to_vec(&resp.unstaged).unwrap().len();
        assert!(
            rows <= 1_000,
            "{file_count} files under one untracked directory became {rows} wire rows \
             ({bytes} bytes of JSON)"
        );
        let folder = resp
            .unstaged
            .iter()
            .find(|row| row.path == "node_modules")
            .expect("the folder is one row");
        assert_eq!(
            folder.folder,
            Some(dux_core::viewmodel::FolderView::Directory {
                file_count: Some(file_count),
                nested_repositories: 0,
                linked_worktrees: 0,
                fingerprint: None,
                nested_repositories_not_staged: 0,
                linked_worktrees_not_staged: 0,
                bare_repositories: Vec::new(),
                files_in_bare_repositories: 0,
                repositories_inside: Vec::new(),
            }),
            "the row says how many files it stands for"
        );
    }

    /// A read that works again takes the standing warning down on its own key,
    /// and says nothing in its place: the list filling in is the news.
    #[tokio::test]
    async fn a_read_that_works_again_withdraws_the_warning_quietly() {
        let (engine, bus, _tmp, _root) = boot();
        let svc = ChangesService::new(engine, bus);
        let mut statuses = svc.engine.subscribe_status();
        let mut clears = svc.engine.subscribe_status_clears();

        for rev in 1..=u64::from(dux_core::changes_status::ERROR_WARN_THRESHOLD) {
            let _ = svc.store_err("s1", rev, 0, Failure::Real);
        }
        let warning = loop {
            let status = statuses.recv().await.expect("a status");
            if status.tone == "warning" {
                break status;
            }
        };
        assert!(warning.message.contains("dux.log"));
        assert!(
            !warning.message.contains("git busy"),
            "git's text stays out of the toast: {}",
            warning.message
        );

        svc.reset_error_streak("s1");

        let key = dux_core::changes_status::warn_key("s1");
        loop {
            if clears.recv().await.expect("a clear").as_deref() == Some(key.as_str()) {
                break;
            }
        }
        while let Ok(status) = statuses.try_recv() {
            assert_ne!(
                status.key.as_deref(),
                Some(key.as_str()),
                "nothing is said in the warning's place: {}",
                status.message
            );
        }
    }

    /// git resolves a relative gitdir from the directory it changed into, so a
    /// worktree reached through a symlink fails with its RESOLVED path in the
    /// text. The warning the failures raise names neither form of it.
    #[tokio::test]
    async fn the_failure_warning_names_neither_form_of_the_worktree_path() {
        let outer = dux_core::test_scratch::ScratchDir::new();
        let real = outer.path().join("real");
        std::fs::create_dir_all(real.join("wt")).unwrap();
        let link = outer.path().join("link");
        std::os::unix::fs::symlink(&real, &link).unwrap();
        let worktree = link.join("wt");
        std::fs::write(worktree.join(".git"), "gitdir: no-such-gitdir\n").unwrap();
        let resolved = std::fs::canonicalize(&worktree).unwrap();
        assert_ne!(worktree, resolved);

        let (engine, bus, _tmp) = boot_session_at(&worktree);
        let svc = ChangesService::new(engine, bus);
        let mut statuses = svc.engine.subscribe_status();
        for _ in 0..dux_core::changes_status::ERROR_WARN_THRESHOLD {
            svc.compute_cached("s1".to_string(), Read::Request).await;
        }
        let message = loop {
            let status = statuses.recv().await.expect("a status");
            if status.tone == "warning" {
                break status.message;
            }
        };
        assert!(
            message.contains("dux.log") && !message.contains("git status failed"),
            "the reason goes to dux.log, not the toast: {message}"
        );
        assert!(
            !message.contains(resolved.to_string_lossy().as_ref())
                && !message.contains(worktree.to_string_lossy().as_ref()),
            "the warning must not carry the server's worktree path: {message}"
        );
    }

    #[tokio::test]
    async fn unknown_session_is_session_not_found() {
        let (engine, bus, _tmp, _root) = boot();
        let svc = ChangesService::new(engine, bus);
        // An unknown session caches NOTHING (no phantom rev row, no warning); the
        // service reports it as gone so the route maps it to 404 (not 503).
        match svc.get("nope").await {
            Err(GitError::SessionNotFound) => {}
            _ => panic!("expected SessionNotFound for an unknown session"),
        }
    }

    #[tokio::test]
    async fn real_session_git_error_is_git_error() {
        let (engine, bus, _tmp, root) = boot();
        let svc = ChangesService::new(engine, bus);
        // A worktree git confirms whose index git cannot read: the listing fails
        // (503), unlike the refusal below.
        std::fs::write(root.join(".git").join("index"), "not an index").unwrap();
        match svc.get("s1").await {
            Err(GitError::Git) => {}
            _ => panic!("expected a git error for a broken index"),
        }
    }

    #[tokio::test]
    async fn real_session_whose_folder_is_no_worktree_is_refused() {
        let (engine, bus, _tmp, _root) = boot();
        let svc = ChangesService::new(engine, bus);
        // A real session whose worktree is not a git repo is refused with the
        // folder's sentence (422), distinct from the unknown-session 404 above.
        match svc.get("s_err").await {
            Err(GitError::Refused(said)) => {
                assert!(
                    said.plain().contains("no longer a git worktree"),
                    "{said:?}"
                );
            }
            _ => panic!("expected a refusal for a non-repo worktree"),
        }
    }

    #[tokio::test]
    async fn single_flight_collapses_concurrent_gets_to_one_compute() {
        let (engine, bus, _tmp, _root) = boot();
        let svc = ChangesService::new(engine, bus);

        // Fire many concurrent GETs on the cold session.
        let mut tasks = Vec::new();
        for _ in 0..16 {
            let svc = Arc::clone(&svc);
            tasks.push(tokio::spawn(async move { svc.get("s1").await.is_ok() }));
        }
        for t in tasks {
            assert!(t.await.unwrap(), "every concurrent GET should succeed");
        }
        assert_eq!(
            svc.compute_count(),
            1,
            "concurrent GETs on a cold session must collapse to exactly one git compute"
        );
    }

    #[tokio::test]
    async fn change_in_only_stat_emits_with_prev_retained() {
        let (engine, bus, _tmp, root) = boot();
        let svc = ChangesService::new(engine, Arc::clone(&bus));

        // Prime the cache (stores prev so the next compute can COMPARE rather than
        // unconditionally emit). f.txt is an `M` unstaged change with one edited line.
        let first = svc.get("s1").await.unwrap_or_else(|_| panic!("ok"));
        // Subscribe AFTER priming so we only observe the recompute's emit, not the
        // priming get's first-compute emit.
        let mut events = bus.subscribe();

        // Add a line: same path, same `M` status, different additions stat. The
        // compare includes additions/deletions, so a recompute (keeping prev) emits.
        std::fs::write(root.join("f.txt"), "line1\nCHANGED\nEXTRA\n").unwrap();
        svc.compute_cached("s1".to_string(), Read::Request).await;

        let ev = tokio::time::timeout(Duration::from_secs(5), events.recv())
            .await
            .expect("event timeout")
            .expect("event");
        let Event::Resource { event, id, rev, .. } = ev;
        assert_eq!(event, "session.changes");
        assert_eq!(id.as_deref(), Some("s1"));
        assert!(
            rev.unwrap() > first.rev,
            "rev must advance on a stat-only change (lists are compared incl. stats)"
        );
    }

    #[tokio::test]
    async fn identical_lists_do_not_emit() {
        let (engine, bus, _tmp, _root) = boot();
        let svc = ChangesService::new(engine, Arc::clone(&bus));

        // Prime, then recompute with no underlying change: no event, same rev.
        let first = svc.get("s1").await.unwrap_or_else(|_| panic!("ok"));
        // Subscribe after priming so the priming emit is not mistaken for a recompute.
        let mut events = bus.subscribe();
        svc.compute_cached("s1".to_string(), Read::Request).await;
        let again = svc.get("s1").await.unwrap_or_else(|_| panic!("ok"));
        assert_eq!(again.rev, first.rev, "rev must not advance with no change");
        assert!(
            tokio::time::timeout(Duration::from_millis(400), events.recv())
                .await
                .is_err(),
            "an unchanged recompute must not emit session.changes"
        );
    }

    #[tokio::test]
    async fn timeout_error_does_not_clobber_a_fresh_ok() {
        let (engine, bus, _tmp, _root) = boot();
        let svc = ChangesService::new(engine, bus);

        // Seed a successful entry (as if a concurrent compute just stored it).
        {
            lock(&svc.cache).insert(
                "s1".to_string(),
                Cached::Ok {
                    rev: 5,
                    generation: 0,
                    kind: ListingKind::Git,
                    prev: (Vec::new(), Vec::new()),
                },
            );
        }

        // A poll-tick timeout error mints a HIGHER rev (it ran later) but must NOT
        // overwrite the concurrent success: `clobber_ok = false`. Otherwise a GET
        // would see a spurious 503 over a perfectly good result.
        let escalated = svc.store_err("s1", 6, 0, Failure::Timeout);
        match lock(&svc.cache).get("s1") {
            Some(Cached::Ok { rev, .. }) => assert_eq!(*rev, 5, "the fresh Ok must survive"),
            _ => panic!("a timeout error clobbered a concurrent success"),
        }
        // It also must not report a failure (nothing was actually wrong), or the
        // shared streak would count a timeout that overwrote nothing.
        assert!(!escalated, "a declined timeout must not report a failure");

        // A GENUINE git error (`clobber_ok = true`) with a higher rev DOES replace
        // the stale success, so a real failure still surfaces as 503.
        let _ = svc.store_err("s1", 7, 0, Failure::Real);
        match lock(&svc.cache).get("s1") {
            Some(Cached::Err { rev, .. }) => assert_eq!(*rev, 7, "a real error must win"),
            _ => panic!("a real git error should replace the stale Ok"),
        }
    }

    #[tokio::test]
    async fn waiter_re_elects_when_entry_predates_required_generation() {
        let (engine, bus, _tmp, _root) = boot();
        let svc = ChangesService::new(engine, bus);

        // Install an inflight slot we control, so the next `compute_cached` parks as
        // a waiter behind this synthetic "owner".
        let (tx, rx) = watch::channel(false);
        {
            lock(&svc.inflight).insert("s1".to_string(), rx);
        }
        // A git mutation bumped the invalidation generation: a compute entering now
        // requires an entry stamped at the new generation.
        *lock(&svc.invalidations)
            .entry("s1".to_string())
            .or_insert(0) += 1;

        let svc_w = Arc::clone(&svc);
        let waiter =
            tokio::spawn(
                async move { svc_w.compute_cached("s1".to_string(), Read::Request).await },
            );
        // Let the waiter reach `wait_for` on the inflight receiver.
        tokio::time::sleep(Duration::from_millis(50)).await;

        // Act as a STALE owner: store a pre-mutation snapshot (generation 0), clear
        // the inflight slot, then wake the waiter.
        {
            lock(&svc.cache).insert(
                "s1".to_string(),
                Cached::Ok {
                    rev: 0,
                    generation: 0,
                    kind: ListingKind::Git,
                    prev: (Vec::new(), Vec::new()),
                },
            );
            lock(&svc.inflight).remove("s1");
        }
        let _ = tx.send(true);

        waiter.await.unwrap();

        // The waiter saw a generation-0 entry while requiring generation 1, so it
        // re-elected and recomputed (the poller never runs for an uninterested
        // session). The fresh entry is stamped at the required generation.
        assert_eq!(
            svc.compute_count(),
            1,
            "a stale-generation entry must trigger exactly one recompute"
        );
        assert_eq!(
            lock(&svc.cache).get("s1").map(super::Cached::generation),
            Some(1),
            "the recompute must stamp the entry at the required generation"
        );
    }

    #[tokio::test]
    async fn waiter_accepts_entry_at_required_generation() {
        let (engine, bus, _tmp, _root) = boot();
        let svc = ChangesService::new(engine, bus);

        let (tx, rx) = watch::channel(false);
        {
            lock(&svc.inflight).insert("s1".to_string(), rx);
        }
        // No invalidation: the waiter requires generation 0.
        let svc_w = Arc::clone(&svc);
        let waiter =
            tokio::spawn(
                async move { svc_w.compute_cached("s1".to_string(), Read::Request).await },
            );
        tokio::time::sleep(Duration::from_millis(50)).await;

        // The owner stores an entry at generation 0 (== required) and wakes the
        // waiter, which must accept it without recomputing.
        {
            lock(&svc.cache).insert(
                "s1".to_string(),
                Cached::Ok {
                    rev: 1,
                    generation: 0,
                    kind: ListingKind::Git,
                    prev: (Vec::new(), Vec::new()),
                },
            );
            lock(&svc.inflight).remove("s1");
        }
        let _ = tx.send(true);
        waiter.await.unwrap();

        assert_eq!(
            svc.compute_count(),
            0,
            "a fresh-enough entry must NOT trigger a recompute"
        );
    }

    fn unstaged_paths(response: &ChangesResponse) -> Vec<String> {
        response.unstaged.iter().map(|f| f.path.clone()).collect()
    }

    /// A poll that finds the worktree's lane busy reads nothing and stores
    /// nothing: no entry, so no error, and nothing for the warning streak.
    #[tokio::test]
    async fn a_poll_with_a_busy_lane_stores_nothing() {
        let (engine, bus, _tmp, root) = boot();
        let svc = ChangesService::new(engine, bus);
        let running = dux_core::changes_lane::ticket(&root).wait();

        svc.compute_cached("s1".to_string(), Read::Poll).await;

        assert!(lock(&svc.cache).get("s1").is_none());
        drop(running);
        assert!(svc.get("s1").await.is_ok());
    }

    /// After a change, a GET behind a lane held past the request wait answers
    /// with the tree as it is now, read without the lock, never the list from
    /// before the change.
    #[tokio::test]
    async fn after_a_change_a_get_behind_a_held_lane_reads_the_tree_as_it_is() {
        let (engine, bus, _tmp, root) = boot();
        let svc = ChangesService::new(engine, bus);
        let before = svc.get("s1").await.unwrap_or_else(|_| panic!("ok"));
        assert_eq!(unstaged_paths(&before), ["f.txt"]);
        svc.set_request_turn_wait(Duration::from_millis(100));
        let running = dux_core::changes_lane::ticket(&root).wait();

        std::fs::write(root.join("new.txt"), "new\n").unwrap();
        svc.invalidate("s1".to_string());
        let after = svc.get("s1").await.unwrap_or_else(|_| panic!("ok"));

        assert_eq!(unstaged_paths(&after), ["f.txt", "new.txt"]);
        drop(running);
    }

    /// A refresh whose rows came back unchanged still answers the waiters that
    /// needed a read after the change, without a second read.
    #[tokio::test]
    async fn an_unchanged_refresh_satisfies_its_waiters_without_a_rerun() {
        let (engine, bus, _tmp, root) = boot();
        let svc = ChangesService::new(engine, bus);
        let _ = svc.get("s1").await;
        assert_eq!(svc.compute_count(), 1);
        *lock(&svc.invalidations)
            .entry("s1".to_string())
            .or_insert(0) += 1;
        let running = dux_core::changes_lane::ticket(&root).wait();

        let owner = tokio::spawn({
            let svc = Arc::clone(&svc);
            async move { svc.compute_cached("s1".to_string(), Read::Request).await }
        });
        while !lock(&svc.inflight).contains_key("s1") {
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
        let waiter = tokio::spawn({
            let svc = Arc::clone(&svc);
            async move { svc.compute_cached("s1".to_string(), Read::Request).await }
        });
        while svc.waiters_joined.load(Ordering::SeqCst) == 0 {
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
        drop(running);
        owner.await.unwrap();
        waiter.await.unwrap();

        assert_eq!(svc.compute_count(), 2, "the waiter read again");
        assert!(svc.read_fresh("s1").is_some(), "the entry is current");
    }

    /// A change in one session leaves every other session's listing current.
    #[tokio::test]
    async fn a_change_in_one_session_leaves_anothers_listing_current() {
        let (engine, bus, _tmp, _root) = boot();
        let svc = ChangesService::new(engine, bus);
        svc.seed_rev_for_test("s1", 3);
        svc.seed_rev_for_test("other", 4);

        svc.invalidate("s1".to_string());

        assert!(svc.read_fresh("other").is_some());
        assert!(svc.cached_listing("other").is_some());
        assert_eq!(svc.invalidation_generation("other"), 0);
        assert_eq!(svc.invalidation_generation("s1"), 1);
    }

    /// When the read a change asked for fails, a GET serves the listing from
    /// before the change, stale, in place of the error.
    #[tokio::test]
    async fn a_failed_read_after_a_change_serves_the_listing_from_before_it() {
        let (engine, bus, _tmp, root) = boot();
        let svc = ChangesService::new(engine, bus);
        let before = svc.get("s1").await.unwrap_or_else(|_| panic!("ok"));
        std::fs::write(root.join(".git").join("index"), "not an index").unwrap();

        svc.invalidate("s1".to_string());
        let after = svc.get("s1").await.unwrap_or_else(|_| panic!("ok"));

        assert_eq!(after.rev, before.rev);
        assert_eq!(unstaged_paths(&after), unstaged_paths(&before));
        assert!(
            svc.read_fresh("s1").is_some(),
            "served within the error window"
        );
    }

    /// A worktree whose read fails every round of the poll is written to dux.log
    /// once, whole, in one line, and written again after a read that worked; a
    /// folder git refuses to read is no failure and is not written at all.
    #[test]
    fn a_read_failing_every_round_is_logged_once_until_a_read_works() {
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap();
        let _entered = runtime.enter();
        let (engine, bus, _tmp, root) = boot();
        let svc = ChangesService::new(engine, bus);
        let rounds = |sessions: &[&str], count: usize| {
            dux_core::logger::capture_for_test(|| {
                runtime.block_on(async {
                    for _ in 0..count {
                        for session in sessions {
                            svc.compute_cached((*session).to_string(), Read::Poll).await;
                        }
                    }
                });
            })
            .1
        };
        let failed_lines = |lines: &[String]| {
            lines
                .iter()
                .filter(|line| line.contains("changed-files compute failed"))
                .count()
        };

        let index = root.join(".git").join("index");
        let kept = std::fs::read(&index).unwrap();
        std::fs::write(&index, "not an index").unwrap();
        let lines = rounds(&["s1", "s_err"], 3);
        assert_eq!(
            failed_lines(&lines),
            1,
            "one line for the failing worktree, not one per round, and none for the \
             refused folder: {lines:#?}"
        );

        std::fs::write(&index, &kept).unwrap();
        assert_eq!(failed_lines(&rounds(&["s1"], 1)), 0);
        std::fs::write(&index, "not an index").unwrap();
        let lines = rounds(&["s1"], 2);
        assert_eq!(
            failed_lines(&lines),
            1,
            "a failure after a good read is logged again: {lines:#?}"
        );
    }

    /// A read that times out every round of the poll is written to dux.log once, and
    /// written again after a read that worked.
    #[test]
    fn a_read_timing_out_every_round_is_logged_once_until_a_read_works() {
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap();
        let _entered = runtime.enter();
        let (engine, bus, _tmp, _root) = boot();
        let svc = ChangesService::new(engine, bus);
        let timed_out_lines = |lines: &[String]| {
            lines
                .iter()
                .filter(|line| line.contains("timed out"))
                .count()
        };

        let ((), lines) = dux_core::logger::capture_for_test(|| {
            runtime.block_on(async {
                for _ in 0..3 {
                    svc.record_poll_timeout("s1").await;
                }
            });
        });
        assert_eq!(
            timed_out_lines(&lines),
            1,
            "one line for the failure, not one or two per round: {lines:#?}"
        );

        runtime.block_on(svc.compute_cached("s1".to_string(), Read::Poll));
        let ((), lines) = dux_core::logger::capture_for_test(|| {
            runtime.block_on(async {
                for _ in 0..2 {
                    svc.record_poll_timeout("s1").await;
                }
            });
        });
        assert_eq!(
            timed_out_lines(&lines),
            1,
            "a timeout after a good read is logged again: {lines:#?}"
        );
    }

    /// An existence check that times out every round is written to dux.log once.
    #[test]
    fn an_existence_check_timing_out_every_round_is_logged_once() {
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap();
        let _entered = runtime.enter();
        let (engine, bus, _tmp, _root) = boot();
        let svc = ChangesService::new(engine, bus);
        let ((), lines) = dux_core::logger::capture_for_test(|| {
            for _ in 0..3 {
                svc.log_existence_timeout("s1");
            }
        });
        assert_eq!(
            lines.iter().filter(|l| l.contains("timed out")).count(),
            1,
            "{lines:#?}"
        );
    }

    /// A plain folder whose read fails every round of the poll is written to dux.log once.
    #[test]
    fn a_plain_folder_read_failing_every_round_is_logged_once() {
        use std::os::unix::fs::PermissionsExt;
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap();
        let _entered = runtime.enter();
        let tmp = dux_core::test_scratch::ScratchDir::new();
        let root = tmp.path().to_path_buf();
        let paths = crate::test_support::test_paths(&root);
        let folder =
            dux_core::agent_folders::create_agent_folder(&root.join("agents"), "made").unwrap();
        {
            let store = SessionStore::open(&paths.sessions_db_path).unwrap();
            seed_plain_folder_session(&store, "made", &folder);
        }
        let engine = crate::test_support::bootstrap_test_engine(&paths).unwrap();
        let handle = crate::test_support::spawn_test_engine(engine, &tmp);
        runtime.block_on(async {
            let deadline = Instant::now() + Duration::from_secs(2);
            while Instant::now() < deadline
                && folder_repo_status_wire(&handle, "made").await.as_deref() != Some("no_repo")
            {
                tokio::time::sleep(Duration::from_millis(20)).await;
            }
        });
        let bus = Arc::new(EventBus::new());
        bus.add_interest(&crate::event_bus::changes_topic("made"));
        let svc = ChangesService::new(handle, bus);
        std::fs::set_permissions(&folder.path, std::fs::Permissions::from_mode(0o000)).unwrap();
        let ((), lines) = dux_core::logger::capture_for_test(|| {
            runtime.block_on(async {
                for _ in 0..3 {
                    svc.compute_cached("made".to_string(), Read::Poll).await;
                }
            });
        });
        std::fs::set_permissions(&folder.path, std::fs::Permissions::from_mode(0o755)).unwrap();
        let failed = lines
            .iter()
            .filter(|l| l.contains("plain-folder read failed"))
            .count();
        assert_eq!(failed, 1, "{lines:#?}");
    }

    #[tokio::test]
    async fn error_is_cached_within_ttl() {
        let (engine, bus, _tmp, _root) = boot();
        let svc = ChangesService::new(engine, bus);

        // A real session whose worktree is not a git repo deterministically caches
        // an error (no git lock flake). An unknown session would NOT cache (404).
        let _ = svc.get("s_err").await;
        let before = svc.compute_count();
        // Repeated GETs during the cached-error window must NOT each spawn git.
        let _ = svc.get("s_err").await;
        let _ = svc.get("s_err").await;
        assert_eq!(
            svc.compute_count(),
            before,
            "GETs during a cached error window must not each spawn git"
        );
    }

    async fn is_worktree_missing(engine: &EngineHandle, id: &str) -> bool {
        match engine.session(id.to_string()).await {
            Ok(Some((session, _))) => match session.workspace {
                dux_core::viewmodel::AgentWorkspaceView::Managed {
                    worktree_missing, ..
                } => worktree_missing,
                dux_core::viewmodel::AgentWorkspaceView::Folder { .. }
                | dux_core::viewmodel::AgentWorkspaceView::External { .. } => false,
            },
            _ => false,
        }
    }

    async fn folder_repo_status_wire(engine: &EngineHandle, id: &str) -> Option<String> {
        match engine.session(id.to_string()).await {
            Ok(Some((session, _))) => match session.workspace {
                dux_core::viewmodel::AgentWorkspaceView::Folder { repo_status, .. } => {
                    Some(repo_status)
                }
                dux_core::viewmodel::AgentWorkspaceView::Managed { .. }
                | dux_core::viewmodel::AgentWorkspaceView::External { .. } => None,
            },
            _ => None,
        }
    }

    fn sample_standalone_session(id: &str, folder: &str) -> dux_core::model::AgentSession {
        let n = now();
        dux_core::model::AgentSession {
            id: id.to_string(),
            slot_tab_id: format!("{id}-slot"),
            provider: dux_core::model::ProviderKind::new("claude"),
            title: None,
            started_providers: Vec::new(),
            desired_running: false,
            auto_reopen_enabled: false,
            status: dux_core::model::SessionStatus::Detached,
            created_at: n,
            updated_at: n,
            last_focused_tab: None,
            workspace: dux_core::model::AgentWorkspace::Folder(
                dux_core::model::FolderWorkspace::chosen(folder.to_string()),
            ),
        }
    }

    #[tokio::test]
    async fn a_deleted_working_copy_is_reported_missing_while_idle_before_the_idle_poll() {
        let (engine, bus, _tmp, wt) = boot();
        assert!(!engine.has_active_processes(), "test requires idle engine");
        let svc = ChangesService::new(engine.clone(), Arc::clone(&bus));
        bus.add_interest(&crate::event_bus::changes_topic("s1"));

        let before = svc
            .get("s1")
            .await
            .unwrap_or_else(|_| panic!("expected Ok"));
        assert!(!before.unstaged.is_empty(), "precondition: unstaged file");
        let computes_before = svc.compute_count();

        let mut events = bus.subscribe();

        std::fs::remove_dir_all(&wt).unwrap();

        // The folder is marked missing first and its cached lists are emptied
        // after, announced by `session.changes`; wait for the announcement, so
        // the lists below are the emptied ones.
        let emptied = tokio::time::timeout(Duration::from_secs(9), async {
            loop {
                let Event::Resource { event, id, .. } =
                    events.recv().await.expect("the bus stays open");
                if event == "session.changes" && id.as_deref() == Some("s1") {
                    break;
                }
            }
        })
        .await;
        assert!(
            emptied.is_ok(),
            "a deleted working copy must be announced before the 10s idle poll"
        );
        assert!(
            is_worktree_missing(&engine, "s1").await,
            "a deleted working copy must be reported missing well before the 10s idle poll"
        );
        assert_eq!(
            svc.compute_count(),
            computes_before,
            "the existence check must notice the missing folder without a full git compute"
        );

        let after = svc
            .get("s1")
            .await
            .unwrap_or_else(|_| panic!("expected empty Ok once missing"));
        assert_eq!(after.staged, Vec::<ChangedFileView>::new());
        assert_eq!(after.unstaged, Vec::<ChangedFileView>::new());
    }

    #[tokio::test]
    async fn the_existence_check_runs_no_git_and_skips_standalone_folders() {
        let tmp = dux_core::test_scratch::ScratchDir::new();
        let root = tmp.path().to_path_buf();
        let broken_wt = root.join("broken_wt");
        std::fs::create_dir_all(&broken_wt).unwrap();
        // Broken gitdir so any git invocation would fail.
        std::fs::write(broken_wt.join(".git"), "gitdir: no-such-gitdir\n").unwrap();

        let standalone_dir = root.join("plain_folder");
        std::fs::create_dir_all(&standalone_dir).unwrap();

        let paths = crate::test_support::test_paths(&root);
        std::fs::create_dir_all(&paths.worktrees_root).unwrap();
        {
            let store = SessionStore::open(&paths.sessions_db_path).unwrap();
            store
                .upsert_project(&ProjectConfig {
                    id: "p1".to_string(),
                    path: root.to_string_lossy().into_owned(),
                    name: Some("p1".to_string()),
                    default_provider: None,
                    leading_branch: None,
                    auto_reopen_agents: None,
                    startup_command: None,
                    env: std::collections::BTreeMap::new(),
                })
                .unwrap();
            store
                .create_session(&sample_session(
                    "s_broken",
                    broken_wt.to_string_lossy().as_ref(),
                ))
                .unwrap();
            store
                .create_session(&sample_standalone_session(
                    "sa1",
                    standalone_dir.to_string_lossy().as_ref(),
                ))
                .unwrap();
        }
        let engine = crate::test_support::bootstrap_test_engine(&paths).unwrap();
        let handle = crate::test_support::spawn_test_engine(engine, &tmp);
        assert!(!handle.has_active_processes(), "test requires idle engine");

        // Wait for startup's one-shot folder probe on `sa1` to settle to `no_repo`.
        let startup_deadline = Instant::now() + Duration::from_secs(2);
        while Instant::now() < startup_deadline {
            if folder_repo_status_wire(&handle, "sa1").await.as_deref() == Some("no_repo") {
                break;
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        assert_eq!(
            folder_repo_status_wire(&handle, "sa1").await.as_deref(),
            Some("no_repo"),
            "precondition: startup probe classified the plain standalone folder"
        );

        let bus = Arc::new(EventBus::new());
        let svc = ChangesService::new(handle.clone(), Arc::clone(&bus));
        bus.add_interest(&crate::event_bus::changes_topic("s_broken"));
        bus.add_interest(&crate::event_bus::changes_topic("sa1"));

        // Let at least one 2s existence check run while both directories exist.
        tokio::time::sleep(Duration::from_millis(2500)).await;
        assert_eq!(
            svc.compute_count(),
            0,
            "the existence check must not run git computes"
        );
        assert!(
            lock(&svc.cache).get("s_broken").is_none(),
            "broken .git must not produce a cached error while the folder exists"
        );
        assert!(
            !is_worktree_missing(&handle, "s_broken").await,
            "folder still exists on disk"
        );

        std::fs::remove_dir_all(&broken_wt).unwrap();
        std::fs::remove_dir_all(&standalone_dir).unwrap();

        let deadline = Instant::now() + Duration::from_secs(5);
        while Instant::now() < deadline {
            if is_worktree_missing(&handle, "s_broken").await {
                break;
            }
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
        assert!(
            is_worktree_missing(&handle, "s_broken").await,
            "deleting the folder with broken .git must be noticed by the existence check"
        );
        assert_eq!(
            svc.compute_count(),
            0,
            "noticing the deleted folder must run zero git computes"
        );
        assert_eq!(
            folder_repo_status_wire(&handle, "sa1").await.as_deref(),
            Some("no_repo"),
            "deleting a standalone folder must not be polled by the working-copy existence check"
        );
    }

    #[tokio::test]
    async fn poll_timings_can_be_shortened_for_tests_and_restore_defaults() {
        let (engine, bus, _tmp, wt) = boot();
        assert!(!engine.has_active_processes(), "test requires idle engine");
        let svc = with_poll_timings(
            PollTimings {
                active: Duration::from_millis(30),
                idle: Duration::from_millis(40),
                existence: Duration::from_millis(30),
            },
            || ChangesService::new(engine.clone(), Arc::clone(&bus)),
        );
        // Outside `with_poll_timings`, the next service inherits production defaults.
        let default_svc = ChangesService::new(engine.clone(), Arc::new(EventBus::new()));
        assert_eq!(*default_svc.timings_tx.borrow(), PollTimings::default());

        bus.add_interest(&crate::event_bus::changes_topic("s1"));
        let first = svc
            .get("s1")
            .await
            .unwrap_or_else(|_| panic!("expected Ok"));
        let mut events = bus.subscribe();

        std::fs::write(wt.join("f.txt"), "line1\nCHANGED\nMORE\n").unwrap();
        let ev = tokio::time::timeout(Duration::from_secs(1), events.recv())
            .await
            .expect("short idle poll should emit well under the 10s default")
            .expect("event");
        let Event::Resource { event, id, rev, .. } = ev;
        assert_eq!(event, "session.changes");
        assert_eq!(id.as_deref(), Some("s1"));
        assert!(rev.unwrap() > first.rev);

        // `set_poll_timings` also wakes a service constructed with default timers.
        let bus2 = Arc::new(EventBus::new());
        let svc2 = ChangesService::new(engine.clone(), Arc::clone(&bus2));
        bus2.add_interest(&crate::event_bus::changes_topic("s1"));
        let _ = svc2.get("s1").await.unwrap_or_else(|_| panic!("ok"));
        svc2.set_poll_timings(PollTimings {
            active: Duration::from_millis(30),
            idle: Duration::from_millis(40),
            existence: Duration::from_millis(30),
        });
        let mut events2 = bus2.subscribe();
        std::fs::write(wt.join("f.txt"), "line1\nCHANGED\nMORE\nAGAIN\n").unwrap();
        let ev2 = tokio::time::timeout(Duration::from_secs(1), events2.recv())
            .await
            .expect("set_poll_timings must wake the sleeping 10s idle loop")
            .expect("event");
        let Event::Resource { event, .. } = ev2;
        assert_eq!(event, "session.changes");
    }

    fn seed_plain_folder_session(
        store: &SessionStore,
        id: &str,
        created: &dux_core::agent_folders::CreatedAgentFolder,
    ) {
        let now = now();
        store
            .create_session(&dux_core::model::AgentSession {
                id: id.to_string(),
                slot_tab_id: format!("{id}-slot"),
                provider: dux_core::model::ProviderKind::new("claude"),
                title: Some(id.to_string()),
                started_providers: Vec::new(),
                desired_running: false,
                auto_reopen_enabled: false,
                status: dux_core::model::SessionStatus::Detached,
                created_at: now,
                updated_at: now,
                last_focused_tab: None,
                workspace: dux_core::model::AgentWorkspace::Folder(
                    dux_core::model::FolderWorkspace {
                        folder_path: created.path.to_string_lossy().into_owned(),
                        origin: dux_core::model::FolderOrigin::CreatedByDux(created.identity),
                    },
                ),
            })
            .unwrap();
    }

    #[tokio::test]
    async fn unwatched_plain_folder_is_never_read_by_poller() {
        let tmp = dux_core::test_scratch::ScratchDir::new();
        let root = tmp.path().to_path_buf();
        let paths = crate::test_support::test_paths(&root);
        let watched_folder =
            dux_core::agent_folders::create_agent_folder(&root.join("agents"), "watched").unwrap();
        let unwatched_folder =
            dux_core::agent_folders::create_agent_folder(&root.join("agents"), "unwatched")
                .unwrap();
        std::fs::write(watched_folder.path.join("notes.md"), "hello\n").unwrap();
        std::fs::write(unwatched_folder.path.join("secret.md"), "quiet\n").unwrap();
        {
            let store = SessionStore::open(&paths.sessions_db_path).unwrap();
            seed_plain_folder_session(&store, "watched", &watched_folder);
            seed_plain_folder_session(&store, "unwatched", &unwatched_folder);
        }
        let engine = crate::test_support::bootstrap_test_engine(&paths).unwrap();
        let handle = crate::test_support::spawn_test_engine(engine, &tmp);
        let deadline = Instant::now() + Duration::from_secs(2);
        while Instant::now() < deadline {
            if folder_repo_status_wire(&handle, "watched").await.as_deref() == Some("no_repo")
                && folder_repo_status_wire(&handle, "unwatched")
                    .await
                    .as_deref()
                    == Some("no_repo")
            {
                break;
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        let bus = Arc::new(EventBus::new());
        let svc = with_poll_timings(
            PollTimings {
                active: Duration::from_millis(25),
                idle: Duration::from_millis(25),
                existence: Duration::from_millis(25),
            },
            || ChangesService::new(handle, Arc::clone(&bus)),
        );

        // Subscribe only to `watched`; `unwatched` must never be polled or cached.
        let watched_topic = crate::event_bus::changes_topic("watched");
        bus.add_interest(&watched_topic);
        let wait_polled = Instant::now() + Duration::from_secs(2);
        while Instant::now() < wait_polled && svc.compute_count() < 2 {
            tokio::time::sleep(Duration::from_millis(15)).await;
        }
        assert!(
            svc.compute_count() >= 2,
            "the watched plain folder must be polled while its pane is shown"
        );
        assert!(
            svc.peek_rev("unwatched").is_none(),
            "the unwatched sibling plain folder must never be read or cached"
        );

        // Hiding the pane drops interest: polling and invalidations stop reading the folder.
        bus.drop_interest(&watched_topic);
        tokio::time::sleep(Duration::from_millis(40)).await;
        let count_after_hide = svc.compute_count();
        std::fs::write(watched_folder.path.join("while-hidden.md"), "hidden\n").unwrap();
        svc.invalidate("watched".to_string());
        tokio::time::sleep(Duration::from_millis(120)).await;
        assert_eq!(
            svc.compute_count(),
            count_after_hide,
            "hiding the Changes pane must stop reading the plain folder"
        );
        assert!(
            svc.peek_rev("unwatched").is_none(),
            "the unwatched folder must remain unread"
        );

        // Showing the pane again resumes polling and picks up changes made while hidden.
        bus.add_interest(&watched_topic);
        let wait_resumed = Instant::now() + Duration::from_secs(2);
        let mut saw_new_file = false;
        while Instant::now() < wait_resumed {
            if let Some((_, unstaged)) = svc.cached_listing("watched")
                && unstaged.iter().any(|f| f.path == "while-hidden.md")
            {
                saw_new_file = true;
                break;
            }
            tokio::time::sleep(Duration::from_millis(15)).await;
        }
        assert!(
            saw_new_file,
            "re-showing the Changes pane must resume reading and surface new files"
        );
    }

    #[tokio::test]
    async fn plain_folder_poll_tick_does_not_reread_unchanged_files() {
        let tmp = dux_core::test_scratch::ScratchDir::new();
        let root = tmp.path().to_path_buf();
        let paths = crate::test_support::test_paths(&root);
        let folder =
            dux_core::agent_folders::create_agent_folder(&root.join("agents"), "made").unwrap();
        std::fs::write(folder.path.join("notes.md"), "one\ntwo\nthree\n").unwrap();
        {
            let store = SessionStore::open(&paths.sessions_db_path).unwrap();
            seed_plain_folder_session(&store, "made", &folder);
        }
        let engine = crate::test_support::bootstrap_test_engine(&paths).unwrap();
        let handle = crate::test_support::spawn_test_engine(engine, &tmp);
        let deadline = Instant::now() + Duration::from_secs(2);
        while Instant::now() < deadline {
            if folder_repo_status_wire(&handle, "made").await.as_deref() == Some("no_repo") {
                break;
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        let bus = Arc::new(EventBus::new());
        let svc = with_poll_timings(
            PollTimings {
                active: Duration::from_millis(25),
                idle: Duration::from_millis(25),
                existence: Duration::from_millis(25),
            },
            || ChangesService::new(handle, Arc::clone(&bus)),
        );

        let topic = crate::event_bus::changes_topic("made");
        bus.add_interest(&topic);
        let wait = Instant::now() + Duration::from_secs(2);
        while Instant::now() < wait && svc.compute_count() < 4 {
            tokio::time::sleep(Duration::from_millis(15)).await;
        }
        assert!(svc.compute_count() >= 4, "expected several poll ticks");
        assert_eq!(
            svc.plain_folder_cache().content_reads(),
            1,
            "multiple poll ticks must read an unchanged file's contents only once"
        );

        // Replace the file in one step, outside the folder, so a poll can never
        // observe the truncate and write as two different file states.
        let replacement = root.join("notes.md.next");
        std::fs::write(&replacement, "1\n2\n3\n4\n5\n").unwrap();
        std::fs::rename(&replacement, folder.path.join("notes.md")).unwrap();
        let wait_edit = Instant::now() + Duration::from_secs(2);
        while Instant::now() < wait_edit {
            if let Some((_, unstaged)) = svc.cached_listing("made")
                && unstaged
                    .iter()
                    .any(|f| f.path == "notes.md" && f.additions == 5)
            {
                break;
            }
            tokio::time::sleep(Duration::from_millis(15)).await;
        }
        assert_eq!(svc.plain_folder_cache().content_reads(), 2);
    }
}
