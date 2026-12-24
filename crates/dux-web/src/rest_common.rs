//! Shared helpers for the REST action routes: connection-scoped status, id
//! length-bounding, the answers a change dux accepted gets, and the create
//! idempotency cache. A create answers `201` when its record ended succeeded at
//! dispatch and `202` with that record otherwise; no route waits for it.

use std::collections::HashMap;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use axum::http::{HeaderMap, StatusCode};
use axum::response::{IntoResponse, Response};
use dux_core::operations::{OperationState, OperationView};
use dux_core::statusline::StatusScope;
use dux_core::wire::WireCommandOutcome;

use crate::engine_actor::EngineHandle;

/// The request header carrying the originating `/ws` connection id, lower-case to
/// match axum's normalized header names.
pub const CONNECTION_ID_HEADER: &str = "x-connection-id";

/// The optional create-idempotency header (`POST /api/v1/sessions`/`/projects`).
pub const IDEMPOTENCY_KEY_HEADER: &str = "idempotency-key";

/// Upper bound on a `:id` path segment before any lookup (matches the
/// length-bounding convention used across the read routes).
pub const MAX_ID_LEN: usize = 128;

/// How long a create's or add's `Idempotency-Key` is remembered: held while
/// a request under it is taken, then pointing at what it made, at the record
/// it was answered with, or at an outcome not known (an answer lost after the
/// engine took it). The engine keeps the record of every keyed create or add
/// it took for at least this long from then, and longer when
/// `operation_retention_seconds` after its end comes later, so a retry
/// answers the first request; short enough that a reused key does not collide.
pub const IDEMPOTENCY_TTL: Duration = Duration::from_secs(600);

/// The class of a live WebSocket connection; only an Events id may scope a REST
/// status toast, and PTY-class ids are never disclosed to clients.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum ConnClass {
    /// A `/ws/events` change+status socket.
    Events,
    /// A `/ws/sessions/:id/pty` agent-provider PTY socket.
    AgentPty,
    /// A `/ws/sessions/:id/terminals/:tid/pty` companion-terminal PTY socket.
    TerminalPty,
}

/// Thread-safe map of live connection id to class, authoritative because every
/// upgraded socket registers on connect and deregisters on disconnect.
#[derive(Default)]
pub(crate) struct ConnectionRegistry {
    entries: Mutex<HashMap<String, Entry>>,
    /// How many distinct browsers have an Events connection open, readable without
    /// the lock by readers outside this crate such as the terminal UI's serving chip.
    browsers_live: Arc<AtomicUsize>,
}

struct Entry {
    class: ConnClass,
    /// What an Events connection is counted under: its browser id, the id of the
    /// connection it succeeds, or its own id; `None` for the other classes.
    browser: Option<String>,
}

impl ConnectionRegistry {
    pub(crate) fn new() -> Self {
        Self::default()
    }

    /// A registry that reports its live browser count into `gauge`; one registry per
    /// gauge, since two would overwrite each other's total.
    pub(crate) fn with_events_gauge(gauge: Arc<AtomicUsize>) -> Self {
        debug_assert_eq!(
            gauge.load(Ordering::Relaxed),
            0,
            "a connection registry's browser gauge must be its own: this one is already counting \
             somebody else's connections"
        );
        gauge.store(0, Ordering::Relaxed);
        Self {
            entries: Mutex::new(HashMap::new()),
            browsers_live: gauge,
        }
    }

    /// Register a live connection id with its class (called on socket upgrade).
    /// An Events connection registered this way counts as a browser of its own.
    pub(crate) fn insert(&self, id: String, class: ConnClass) {
        let browser = (class == ConnClass::Events).then(|| format!("connection:{id}"));
        self.put(id, Entry { class, browser });
    }

    /// Register a browser tab's Events connection under its browser id, or under the
    /// connection it succeeds when it named none; the id decides nothing else.
    pub(crate) fn insert_events(
        &self,
        id: String,
        browser: Option<&dux_core::attachments::BrowserId>,
        after: Option<&str>,
    ) {
        let mut entries = self
            .entries
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let key = match browser {
            Some(browser) => format!("browser:{}", browser.as_str()),
            None => after
                .and_then(|old| entries.get(old))
                .and_then(|old| old.browser.clone())
                .unwrap_or_else(|| format!("connection:{id}")),
        };
        entries.insert(
            id,
            Entry {
                class: ConnClass::Events,
                browser: Some(key),
            },
        );
        self.recount(&entries);
    }

    fn put(&self, id: String, entry: Entry) {
        let mut entries = self
            .entries
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        entries.insert(id, entry);
        self.recount(&entries);
    }

    /// Deregister a connection id (called on socket disconnect), freeing its slot.
    pub(crate) fn remove(&self, id: &str) {
        let mut entries = self
            .entries
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        entries.remove(id);
        self.recount(&entries);
    }

    /// Set the gauge from the map under its lock, so a concurrent insert and remove
    /// cannot drift; only Events sockets count.
    fn recount(&self, entries: &HashMap<String, Entry>) {
        let browsers: std::collections::HashSet<&str> = entries
            .values()
            .filter(|entry| entry.class == ConnClass::Events)
            .filter_map(|entry| entry.browser.as_deref())
            .collect();
        self.browsers_live.store(browsers.len(), Ordering::Relaxed);
    }

    /// How many browsers are connected right now: every tab of one browser
    /// profile counted once.
    #[cfg(test)]
    pub(crate) fn browsers_count(&self) -> usize {
        self.browsers_live.load(Ordering::Relaxed)
    }

    /// Whether `id` is a currently-live connection.
    #[cfg(test)]
    pub(crate) fn contains(&self, id: &str) -> bool {
        self.entries.lock().unwrap().contains_key(id)
    }

    /// The class of a live connection, or `None`; [`scope_from_headers`] requires an
    /// Events-class id rather than any registered id.
    pub(crate) fn class_of(&self, id: &str) -> Option<ConnClass> {
        self.entries
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .get(id)
            .map(|entry| entry.class)
    }

    /// Whether `id` names a connection that is still up, whatever its class; the
    /// status forwarder asks only whether anybody is at an address.
    pub(crate) fn is_live(&self, id: &str) -> bool {
        self.entries
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .contains_key(id)
    }
}

/// Derive the [`StatusScope`] from the optional `X-Connection-Id` header: a present,
/// bounded, live Events-class id scopes the toasts; anything else broadcasts.
pub(crate) fn scope_from_headers(
    headers: &HeaderMap,
    registry: &ConnectionRegistry,
) -> StatusScope {
    headers
        .get(CONNECTION_ID_HEADER)
        .and_then(|v| v.to_str().ok())
        .map(str::trim)
        .filter(|id| !id.is_empty())
        // Bound length (chars, not bytes) before any registry lookup.
        .filter(|id| id_within_bound(id))
        // Only Events-class connections are ever disclosed to clients; a PTY-class
        // id in the header must not scope-and-silence toasts.
        .filter(|id| registry.class_of(id) == Some(ConnClass::Events))
        .map_or(StatusScope::All, |id| {
            StatusScope::Connection(id.to_string())
        })
}

/// 404 for an unknown or over-length session id; the over-length guard calls this
/// before the engine lookup, so an outsized id never reaches the actor.
pub fn unknown_session() -> Response {
    crate::answer::unknown(dux_core::answer::Subject::Session).into_response()
}

/// 404 for an unknown or over-length project id.
pub fn unknown_project() -> Response {
    crate::answer::unknown(dux_core::answer::Subject::Project).into_response()
}

/// Whether a wire outcome is a soft refusal returned through an error status.
pub(crate) fn outcome_is_error(outcome: &WireCommandOutcome) -> bool {
    outcome
        .status
        .as_ref()
        .is_some_and(|status| status.tone == "error")
}

/// Answer a change the engine refused or failed, or never took or answered,
/// by the reason it carries.
pub(crate) fn refusal(failure: impl Into<crate::engine_actor::WireFailure>) -> Response {
    crate::answer::Answer::from(failure.into()).into_response()
}

/// The refusal a change whose outcome came back as a status saying it was not
/// made, rather than an engine error, stands for, said in the status's
/// sentence, by why the engine says it was not made. One it gives no why for
/// is a failure.
pub(crate) fn not_made(outcome: WireCommandOutcome) -> crate::engine_actor::WireError {
    use dux_core::answer::Reason;
    use dux_core::wire::NotMade;
    let mut operation = None;
    let mut subject = None;
    let reason = match outcome.not_made {
        Some(NotMade::Refused) => Reason::Refused,
        Some(NotMade::InTheWay) => Reason::InTheWay,
        Some(NotMade::HeldBy { operation: holder }) => {
            operation = Some(holder);
            Reason::InTheWay
        }
        Some(NotMade::ListChanged) => {
            subject = Some(dux_core::answer::Subject::List);
            Reason::Changed
        }
        Some(NotMade::CreateInFlight { operation: holder }) => {
            operation = holder;
            Reason::CreateInFlight
        }
        Some(NotMade::Failed) => Reason::Failed,
        Some(NotMade::HalfSaved) => {
            operation = outcome.operation.as_ref().map(|record| record.id.clone());
            Reason::HalfSaved
        }
        None => {
            dux_core::logger::warn(&format!(
                "a change came back error-toned with no reason it was not made: {:?}",
                outcome.status
            ));
            Reason::Failed
        }
    };
    let (message, segments) = outcome
        .status
        .map_or_default(|status| (status.message, status.segments));
    crate::engine_actor::WireError {
        reason,
        subject,
        operation,
        segments: segments.map(Vec::into_boxed_slice),
        ..message.into()
    }
}

/// The answer to a change whose outcome came back as a status saying it was
/// not made rather than an engine error: see [`not_made`].
pub(crate) fn error_outcome(outcome: WireCommandOutcome) -> Response {
    refusal(not_made(outcome))
}

/// The answer to a delete dispatched under its record: `204` when the record
/// ended succeeded at dispatch and the client did not ask to follow it, else
/// `202` with the record; a soft refusal or an engine error by its reason.
pub(crate) fn delete_answer(
    result: Result<Guarded, crate::engine_actor::WireFailure>,
    operation: &OperationQuery,
) -> Response {
    match result {
        Ok(guarded) if outcome_is_error(&guarded.outcome) => error_outcome(guarded.outcome),
        Ok(guarded) if operation.asked() => operation_accepted(&guarded.record),
        Ok(guarded) => settled_or_accepted(guarded.record.as_ref(), |_| {
            StatusCode::NO_CONTENT.into_response()
        }),
        Err(failure) => refusal(failure),
    }
}

/// The answer to a change dispatched under its record: the refusal when the
/// engine declined it, whose record goes and is not named; `202` with the
/// record when the client follows it; otherwise `done` when the record ended
/// succeeded at dispatch, and `202` with the record while it runs or when it
/// ended in a way only the record states.
pub(crate) fn recorded_answer(
    state: &crate::server::AppState,
    result: Result<WireCommandOutcome, crate::engine_actor::WireFailure>,
    operation: &OperationQuery,
    done: impl FnOnce(WireCommandOutcome) -> Response,
) -> Response {
    recorded_answer_applying(state, result, operation, None, done)
}

/// [`recorded_answer`] for a change that, answered half-saved, names
/// `applied` in `x-dux-done` as the part of the request that took effect.
pub(crate) fn recorded_answer_applying(
    state: &crate::server::AppState,
    result: Result<WireCommandOutcome, crate::engine_actor::WireFailure>,
    operation: &OperationQuery,
    applied: Option<dux_core::answer::DonePart>,
    done: impl FnOnce(WireCommandOutcome) -> Response,
) -> Response {
    match result {
        Ok(outcome) if outcome.not_made.is_some() => declined(state, outcome, applied),
        Ok(outcome) if operation.asked() => operation_accepted(outcome.operation.as_deref()),
        Ok(outcome) => {
            let record = outcome.operation.clone();
            settled_or_accepted(record.as_deref(), |_| done(outcome))
        }
        Err(failure) => refusal(failure),
    }
}

/// [`recorded_answer`] for a change that did part of its work at dispatch and
/// says what in `made`: the whole `200` body when its record ended succeeded at
/// dispatch, and beside the record in the `202` while the rest still runs or the
/// client follows it, so a client learns it at once either way.
pub(crate) fn recorded_answer_carrying<T: serde::Serialize>(
    state: &crate::server::AppState,
    result: Result<WireCommandOutcome, crate::engine_actor::WireFailure>,
    operation: &OperationQuery,
    made: impl FnOnce(&WireCommandOutcome) -> T,
) -> Response {
    match result {
        Ok(outcome) if outcome.not_made.is_some() => declined(state, outcome, None),
        Ok(outcome) => {
            let carried = made(&outcome);
            match outcome.operation.as_deref() {
                Some(record) if !operation.asked() && record.state == OperationState::Succeeded => {
                    (StatusCode::OK, axum::Json(carried)).into_response()
                }
                Some(record) => crate::answer::record_carrying(record, &carried),
                None => crate::answer::accepted_without_record(),
            }
        }
        Err(failure) => refusal(failure),
    }
}

/// The refusal a change the engine declined answers with; its record goes and is
/// not named, and a half-saved one names `applied` in `x-dux-done`.
fn declined(
    state: &crate::server::AppState,
    mut outcome: WireCommandOutcome,
    applied: Option<dux_core::answer::DonePart>,
) -> Response {
    if let Some(record) = &outcome.operation_id {
        state.engine.operations().discard(record);
    }
    // The answer names no record it discarded.
    outcome.operation = None;
    let error = not_made(outcome);
    let half_saved = error.reason == dux_core::answer::Reason::HalfSaved;
    let answer = crate::answer::Answer::from(crate::engine_actor::WireFailure::from(error));
    match applied.filter(|_| half_saved) {
        Some(applied) => answer.done([applied]).into_response(),
        None => answer.into_response(),
    }
}

/// The answer to a change dispatched with no record: `done` when it was made,
/// and the refusal by why the engine declined it when it says it was not.
pub(crate) fn unrecorded_answer(
    result: Result<WireCommandOutcome, crate::engine_actor::WireFailure>,
    done: impl FnOnce(WireCommandOutcome) -> Response,
) -> Response {
    match result {
        Ok(outcome) if outcome.not_made.is_some() => error_outcome(outcome),
        Ok(outcome) => done(outcome),
        Err(failure) => refusal(failure),
    }
}

/// `?operation=1` on a change route (see the module doc); absent or `0`, the route
/// gives its usual reply.
#[derive(serde::Deserialize, Default)]
pub(crate) struct OperationQuery {
    #[serde(default)]
    operation: u8,
}

impl OperationQuery {
    pub(crate) fn asked(&self) -> bool {
        self.operation != 0
    }
}

/// `202` with the record of a change dux accepted ([`crate::answer::record`]):
/// the snapshot the engine handed back rather than a fresh read, so a record
/// already retired still answers. With no record,
/// [`crate::answer::accepted_without_record`]: the record of a change dux
/// accepted cannot be found.
pub(crate) fn operation_accepted<'a>(record: impl Into<Option<&'a OperationView>>) -> Response {
    match record.into() {
        Some(record) => crate::answer::record(record),
        None => crate::answer::accepted_without_record(),
    }
}

/// [`operation_accepted`] from the record the engine left in an
/// [`crate::engine_actor::OperationTicket`]'s slot.
pub(crate) fn ticket_accepted(record: &std::sync::OnceLock<OperationView>) -> Response {
    operation_accepted(record.get())
}

/// What a change dux took under its record answers when the client did not
/// ask to follow it: `done` when the record ended succeeded at dispatch, else
/// `202` with the record, as [`operation_accepted`] answers it.
pub(crate) fn settled_or_accepted(
    record: Option<&OperationView>,
    done: impl FnOnce(&OperationView) -> Response,
) -> Response {
    match record {
        Some(record) if record.state == OperationState::Succeeded => done(record),
        record => operation_accepted(record),
    }
}

/// `force_stop=true` on a close: a terminal or tab already closing has its
/// program force-stopped now. Without it, closing one answers that it is already
/// closing, so a stale polite close from another device stops nothing early.
#[derive(serde::Deserialize, Default)]
pub(crate) struct ForceStopQuery {
    #[serde(default)]
    force_stop: bool,
}

impl ForceStopQuery {
    /// Whether the close asked to force-stop a target already closing.
    pub(crate) fn asked(&self) -> bool {
        self.force_stop
    }
}

/// `force_connected`: `true` skips the attached refusal over everybody; a comma-separated
/// list of [`dux_core::attachments::Blocker::key`]s skips it over exactly those.
#[derive(serde::Deserialize, Default)]
pub(crate) struct ForceConnectedQuery {
    #[serde(default)]
    force_connected: Option<String>,
}

impl ForceConnectedQuery {
    /// Whether it says to go ahead over everybody (`true`), which is also what
    /// goes ahead over a device driving the row; a list of blockers does not.
    pub(crate) fn over_everybody(&self) -> bool {
        self.decision() == (true, None)
    }

    /// Whether to go ahead over somebody attached, and over whom (`None` for
    /// everybody).
    fn decision(&self) -> (bool, Option<std::collections::BTreeSet<String>>) {
        match self.force_connected.as_deref().map(str::trim) {
            None | Some("" | "false") => (false, None),
            Some("true") => (true, None),
            Some(keys) => (
                true,
                Some(
                    keys.split(',')
                        .map(str::trim)
                        .filter(|key| !key.is_empty())
                        .map(str::to_string)
                        .collect(),
                ),
            ),
        }
    }
}

/// The `blockers` of a `409 attached` answer: each blocker as it serializes, plus
/// the `key` a dialog sends back in `force_connected` to go ahead over exactly those.
pub(crate) fn blockers_with_keys(
    blockers: &[dux_core::attachments::Blocker],
) -> Vec<serde_json::Value> {
    blockers
        .iter()
        .map(|blocker| {
            let mut value = serde_json::to_value(blocker).unwrap_or_default();
            value["key"] = serde_json::Value::String(blocker.key());
            value
        })
        .collect()
}

/// The requesting tab's own events connection, exempt from the guard, when it is live and
/// from the request's address: the guard stops accidents, and any client may force past it.
pub(crate) fn exempt_requester(
    attachments: &dux_core::attachments::Attachments,
    scope: &StatusScope,
    address: Option<std::net::IpAddr>,
    now: std::time::Instant,
) -> Option<String> {
    match scope {
        StatusScope::Connection(id) if attachments.linkable(id, address, now) => Some(id.clone()),
        _ => None,
    }
}

/// Dispatch a change that would end terminals under an operation record of `kind`;
/// the attached refusal is the finished `Err`, and anything else is the route's.
pub(crate) async fn dispatch_guarded(
    state: &crate::server::AppState,
    command: dux_core::wire::WireCommand,
    headers: &HeaderMap,
    kind: dux_core::operations::OperationKind,
    operation: &OperationQuery,
    force: &ForceConnectedQuery,
    client: &crate::server::SocketClient,
) -> Result<Result<Guarded, crate::engine_actor::WireFailure>, RouteRejection> {
    dispatch_under_guard(
        state,
        command,
        headers,
        Some((kind, operation)),
        force,
        client,
    )
    .await
}

/// Dispatch a change that would end terminals and keeps no operation record;
/// the attached refusal is the finished `Err`, and anything else is the route's.
pub(crate) async fn dispatch_guarded_unrecorded(
    state: &crate::server::AppState,
    command: dux_core::wire::WireCommand,
    headers: &HeaderMap,
    force: &ForceConnectedQuery,
    client: &crate::server::SocketClient,
) -> Result<Result<WireCommandOutcome, crate::engine_actor::WireFailure>, RouteRejection> {
    dispatch_under_guard(state, command, headers, None, force, client)
        .await
        .map(|dispatched| dispatched.map(|guarded| guarded.outcome))
}

/// A change the client asked to follow (`?operation=1`) whose work outlives the
/// request: `202` with the record its final ends, or the refusal.
pub(crate) async fn followed_change(
    state: &crate::server::AppState,
    command: dux_core::wire::WireCommand,
    headers: &HeaderMap,
    kind: dux_core::operations::OperationKind,
    operation: &OperationQuery,
    force: &ForceConnectedQuery,
    client: &crate::server::SocketClient,
) -> Response {
    match dispatch_guarded(state, command, headers, kind, operation, force, client).await {
        Ok(Ok(guarded)) => operation_accepted(&guarded.record),
        Ok(Err(failure)) => refusal(failure),
        Err(refused) => refused.into_response(),
    }
}

/// `record` is the change's operation record kind and whether the client asked
/// to follow it, or `None` for a change that keeps no record.
async fn dispatch_under_guard(
    state: &crate::server::AppState,
    command: dux_core::wire::WireCommand,
    headers: &HeaderMap,
    record: Option<(dux_core::operations::OperationKind, &OperationQuery)>,
    force: &ForceConnectedQuery,
    client: &crate::server::SocketClient,
) -> Result<Result<Guarded, crate::engine_actor::WireFailure>, RouteRejection> {
    let kind = record.map(|(kind, _)| kind);
    let answered = record.is_some_and(|(_, operation)| operation.asked());
    let scope = scope_from_headers(headers, &state.connections);
    let (force_connected, accepted_connected) = force.decision();
    let followed = crate::engine_actor::Followed {
        kind,
        answered,
        force_connected,
        accepted_connected,
        requester: exempt_requester(
            state.engine.attachments(),
            &scope,
            client.address(),
            std::time::Instant::now(),
        ),
        keep_until: None,
    };
    match state
        .engine
        .apply_wire_guarded(command, scope, followed)
        .await
    {
        Ok(outcome) => Ok(Ok(Guarded {
            record: outcome.operation.as_deref().cloned(),
            outcome,
        })),
        Err(failure) if failure.reason() == dux_core::answer::Reason::Attached => {
            Err(refusal(failure).into())
        }
        Err(failure) => Ok(Err(failure)),
    }
}

/// What [`dispatch_guarded`] hands back for a change it dispatched.
pub(crate) struct Guarded {
    pub(crate) outcome: WireCommandOutcome,
    /// The change's record when it was dispatched under one and the record can
    /// be found.
    pub(crate) record: Option<OperationView>,
}

/// A boxed error arm for helpers whose failure is a ready-made axum [`Response`];
/// boxing shrinks the `Result` that `result_large_err` rejects, not suppressing it.
#[derive(Debug)]
pub struct RouteRejection(Box<Response>);

impl From<Response> for RouteRejection {
    fn from(resp: Response) -> Self {
        Self(Box::new(resp))
    }
}

impl IntoResponse for RouteRejection {
    fn into_response(self) -> Response {
        *self.0
    }
}

/// A JSON request body; one that cannot be read is answered 400 `invalid`, or
/// 413 `too-large` when it is over the route's body limit.
#[derive(Debug)]
pub struct DuxJson<T>(pub T);

impl<T, S> axum::extract::FromRequest<S> for DuxJson<T>
where
    axum::Json<T>:
        axum::extract::FromRequest<S, Rejection = axum::extract::rejection::JsonRejection>,
    S: Send + Sync,
{
    type Rejection = crate::answer::Answer;

    async fn from_request(
        request: axum::extract::Request,
        state: &S,
    ) -> Result<Self, Self::Rejection> {
        axum::Json::<T>::from_request(request, state)
            .await
            .map(|axum::Json(value)| Self(value))
            .map_err(|rejection| unreadable_body(&rejection))
    }
}

/// A JSON request body the request may leave out: no `Content-Type` is no
/// body, and one that cannot be read is answered as [`DuxJson`] answers it.
impl<T, S> axum::extract::OptionalFromRequest<S> for DuxJson<T>
where
    axum::Json<T>:
        axum::extract::OptionalFromRequest<S, Rejection = axum::extract::rejection::JsonRejection>,
    S: Send + Sync,
{
    type Rejection = crate::answer::Answer;

    async fn from_request(
        request: axum::extract::Request,
        state: &S,
    ) -> Result<Option<Self>, Self::Rejection> {
        <axum::Json<T> as axum::extract::OptionalFromRequest<S>>::from_request(request, state)
            .await
            .map(|body| body.map(|axum::Json(value)| Self(value)))
            .map_err(|rejection| unreadable_body(&rejection))
    }
}

/// How a write treats the paths it names.
#[derive(Clone, Copy)]
pub(crate) enum Landing {
    /// It creates or overwrites at the path.
    At,
    /// It removes or moves the path, with everything under it.
    Taking,
    /// It unlinks a symbolic link at its own path, never following it.
    UnlinkingLink,
}

/// Why [`check_landing`] refused a write.
pub(crate) enum LandingError {
    /// Another device drives an agent whose folder a target lands in.
    Driven(dux_core::engine::RowDriven),
    /// The blocking check task failed to finish.
    TaskFailed(tokio::task::JoinError),
}

/// Why [`acquire_path_holds`] could not hold a path.
pub(crate) enum HoldPathsError {
    /// Another worktree operation holds a path.
    Refused(dux_core::worktree_ops::HoldRefused),
    /// The blocking hold task failed to finish.
    TaskFailed(tokio::task::JoinError),
}

/// Why [`acquire_target_holds`] refused or failed to hold a write's targets.
pub(crate) enum HoldTargetsError {
    /// The engine refused the write for the row itself.
    Admit(RouteRejection),
    /// A target landed in a folder another device drives, or its check failed.
    Landing(LandingError),
    /// Holding one of the paths was refused or failed.
    Hold(HoldPathsError),
}

/// Check whether any of `paths` lands in the folder of an agent another device
/// drives, resolving paths off the runtime. Returns `folders` on success so a
/// caller that also checks a nested target can reuse it without re-asking.
pub(crate) async fn check_landing(
    folders: dux_core::engine::DrivenFolders,
    paths: Vec<std::path::PathBuf>,
    landing: Landing,
) -> Result<dux_core::engine::DrivenFolders, LandingError> {
    if folders.is_empty() {
        return Ok(folders);
    }
    let result = tokio::task::spawn_blocking(move || {
        let refusal = paths.iter().find_map(|path| {
            match landing {
                Landing::At => folders.refusal_inside(path),
                Landing::Taking => folders.refusal_touching(path),
                Landing::UnlinkingLink => folders.refusal_unlinking_link(path),
            }
            .cloned()
        });
        (folders, refusal)
    })
    .await;
    match result {
        Ok((folders, None)) => Ok(folders),
        Ok((_, Some(driven))) => Err(LandingError::Driven(driven)),
        Err(e) => Err(LandingError::TaskFailed(e)),
    }
}

/// Hold every one of `paths` for a write off the runtime, asking nothing about who drives.
pub(crate) async fn acquire_path_holds(
    state: &crate::server::AppState,
    paths: Vec<std::path::PathBuf>,
    kind: dux_core::worktree_ops::WorktreeOpKind,
) -> Result<Vec<dux_core::worktree_ops::WorktreeOpGuard>, HoldPathsError> {
    let ops = state.engine.worktree_ops().clone();
    match tokio::task::spawn_blocking(move || {
        paths
            .iter()
            .map(|path| ops.hold(path, kind).map_err(HoldPathsError::Refused))
            .collect::<Result<Vec<_>, HoldPathsError>>()
    })
    .await
    {
        Ok(holds) => holds,
        Err(e) => Err(HoldPathsError::TaskFailed(e)),
    }
}

/// Admit `row`, check where `targets` (or `root` when `targets` is empty) land,
/// and hold `root` plus every target.
pub(crate) async fn acquire_target_holds(
    state: &crate::server::AppState,
    row: &dux_core::engine::RowChange,
    root: &std::path::Path,
    targets: &[&str],
    kind: dux_core::worktree_ops::WorktreeOpKind,
) -> Result<
    (
        Vec<dux_core::worktree_ops::WorktreeOpGuard>,
        dux_core::engine::DrivenFolders,
    ),
    HoldTargetsError,
> {
    let folders = state
        .engine
        .admit_write(row.clone())
        .await
        .map_err(HoldTargetsError::Admit)?;
    let mut paths = vec![root.to_path_buf()];
    paths.extend(targets.iter().map(|target| root.join(target)));
    let landing = if targets.is_empty() {
        paths.clone()
    } else {
        paths[1..].to_vec()
    };
    let folders = check_landing(folders, landing, Landing::At)
        .await
        .map_err(HoldTargetsError::Landing)?;
    let holds = acquire_path_holds(state, paths, kind)
        .await
        .map_err(HoldTargetsError::Hold)?;
    Ok((holds, folders))
}

fn answered_landing_error(err: LandingError) -> RouteRejection {
    match err {
        LandingError::Driven(driven) => crate::row_asker::driven_prose_refusal(&driven.prose()),
        LandingError::TaskFailed(e) => {
            crate::answer::task_failed("check where the write lands", &e)
                .into_response()
                .into()
        }
    }
}

fn answered_hold_error(err: HoldPathsError, what: &str) -> RouteRejection {
    match err {
        HoldPathsError::Refused(refused) => {
            hold_refusal_answer(&refused, what).into_response().into()
        }
        HoldPathsError::TaskFailed(e) => crate::answer::task_failed("hold the folder", &e)
            .into_response()
            .into(),
    }
}

/// The `409 in-the-way` answer for a folder held by another worktree operation,
/// keeping the path as a name chip.
pub(crate) fn hold_refusal_answer(
    refused: &dux_core::worktree_ops::HoldRefused,
    what: &str,
) -> crate::answer::Answer {
    let text = refused.sentence(what);
    match text.prose() {
        Some(prose) => {
            crate::answer::Answer::prose(dux_core::answer::Reason::InTheWay, prose.clone())
        }
        None => crate::answer::Answer::new(dux_core::answer::Reason::InTheWay, text.message()),
    }
}

/// The `409 in-the-way` answer when a destructive claim on `path` is refused.
pub(crate) fn claim_destructive_refusal(
    what: &str,
    path: &std::path::Path,
    refused: &dux_core::worktree_ops::ClaimRefused,
) -> crate::answer::Answer {
    crate::answer::Answer::prose(
        dux_core::answer::Reason::InTheWay,
        refused.prose(what, path),
    )
}

/// Hold `root` for a write after refusing where another device drives the row or `root`.
pub(crate) async fn hold_root_answered(
    state: &crate::server::AppState,
    row: &dux_core::engine::RowChange,
    root: &std::path::Path,
    kind: dux_core::worktree_ops::WorktreeOpKind,
    what: &str,
) -> Result<
    (
        dux_core::worktree_ops::WorktreeOpGuard,
        dux_core::engine::DrivenFolders,
    ),
    RouteRejection,
> {
    let (mut holds, folders) = acquire_target_holds(state, row, root, &[], kind)
        .await
        .map_err(|err| match err {
            HoldTargetsError::Admit(r) => r,
            HoldTargetsError::Landing(e) => answered_landing_error(e),
            HoldTargetsError::Hold(e) => answered_hold_error(e, what),
        })?;
    Ok((holds.swap_remove(0), folders))
}

/// Hold every path an editor operation touches, not its root, after refusing the
/// write where another device drives the row or an agent whose folder a target lands in.
pub(crate) async fn hold_targets_answered(
    state: &crate::server::AppState,
    row: &dux_core::engine::RowChange,
    root: &std::path::Path,
    targets: &[&str],
    kind: dux_core::worktree_ops::WorktreeOpKind,
    what: &str,
) -> Result<Vec<dux_core::worktree_ops::WorktreeOpGuard>, RouteRejection> {
    acquire_target_holds(state, row, root, targets, kind)
        .await
        .map(|(holds, _)| holds)
        .map_err(|err| match err {
            HoldTargetsError::Admit(r) => r,
            HoldTargetsError::Landing(e) => answered_landing_error(e),
            HoldTargetsError::Hold(e) => answered_hold_error(e, what),
        })
}

/// Refuse a write to `paths` when one lands in the folder of an agent another device
/// drives, with a `423` naming that agent and its driver. Resolves paths off the runtime.
pub(crate) async fn refuse_landing_answered(
    folders: dux_core::engine::DrivenFolders,
    paths: Vec<std::path::PathBuf>,
    landing: Landing,
) -> Result<(), RouteRejection> {
    check_landing(folders, paths, landing)
        .await
        .map(|_| ())
        .map_err(answered_landing_error)
}

/// Judge a delete or move against folders another device drives: removing or moving
/// a link is checked at its own path and parent, never its target; anything else is
/// checked as taking everything under it.
pub(crate) async fn refuse_destructive_landing_answered(
    folders: dux_core::engine::DrivenFolders,
    source: std::path::PathBuf,
    destination: Option<std::path::PathBuf>,
) -> Result<(), RouteRejection> {
    if folders.is_empty() {
        return Ok(());
    }
    let refusal = tokio::task::spawn_blocking(move || {
        folders
            .refusal_deleting(&source)
            .or_else(|| {
                destination
                    .as_deref()
                    .and_then(|dest| folders.refusal_touching(dest))
            })
            .cloned()
    })
    .await;
    match refusal {
        Ok(None) => Ok(()),
        Ok(Some(driven)) => Err(crate::row_asker::driven_prose_refusal(&driven.prose())),
        Err(e) => Err(answered_landing_error(LandingError::TaskFailed(e))),
    }
}

/// What a destructive file operation holds while it runs. Dropping it releases
/// both the root hold and every target claim.
pub(crate) struct DestructiveGuard {
    _root: dux_core::worktree_ops::WorktreeOpGuard,
    pub(crate) claims: Vec<dux_core::worktree_ops::DestructiveClaim>,
}

/// Hold `root` and claim every target in `targets` off the runtime so nothing
/// lands there before the destructive operation finishes.
pub(crate) async fn guard_destructive_targets_answered(
    state: &crate::server::AppState,
    root: std::path::PathBuf,
    targets: Vec<std::path::PathBuf>,
    kind: dux_core::worktree_ops::WorktreeOpKind,
    as_what: &'static str,
    what: &str,
) -> Result<DestructiveGuard, RouteRejection> {
    let ops = state.engine.worktree_ops().clone();
    let doing = what.to_string();
    let doing_for_task = doing.clone();
    tokio::task::spawn_blocking(move || {
        let mut guard = DestructiveGuard {
            _root: ops.hold(&root, kind).map_err(|refused| {
                RouteRejection::from(hold_refusal_answer(&refused, &doing).into_response())
            })?,
            claims: Vec::new(),
        };
        let root_key = dux_core::worktree_ops::lexical_key(&root);
        for path in targets {
            if dux_core::worktree_ops::spelled_same(
                &dux_core::worktree_ops::lexical_key(&path),
                &root_key,
            ) {
                continue;
            }
            match ops.claim_for_destructive_as(
                &path,
                dux_core::worktree_ops::DESTRUCTIVE_CLAIM_WAIT,
                as_what,
            ) {
                Ok(claim) => guard.claims.push(claim),
                Err(reason) => {
                    return Err(claim_destructive_refusal(&doing, &path, &reason)
                        .into_response()
                        .into());
                }
            }
        }
        Ok(guard)
    })
    .await
    .map_err(|e| {
        RouteRejection::from(crate::answer::task_failed(&doing_for_task, &e).into_response())
    })?
}

/// Claim `target` for a delete whose caller already holds the root, off the runtime.
pub(crate) async fn claim_destructive_target_answered(
    state: &crate::server::AppState,
    target: std::path::PathBuf,
    as_what: &'static str,
    what: &str,
) -> Result<dux_core::worktree_ops::DestructiveClaim, RouteRejection> {
    let ops = state.engine.worktree_ops().clone();
    let claimed = target.clone();
    let doing = what.to_string();
    match tokio::task::spawn_blocking(move || {
        ops.claim_for_destructive_as(
            &claimed,
            dux_core::worktree_ops::DESTRUCTIVE_CLAIM_WAIT,
            as_what,
        )
    })
    .await
    {
        Ok(Ok(claim)) => Ok(claim),
        Ok(Err(reason)) => Err(claim_destructive_refusal(&doing, &target, &reason)
            .into_response()
            .into()),
        Err(e) => Err(crate::answer::task_failed(&doing, &e)
            .into_response()
            .into()),
    }
}

/// The answer to a JSON body axum could not read: 413 `too-large` over the
/// route's body limit, else 400 `invalid`.
pub(crate) fn unreadable_body(
    rejection: &axum::extract::rejection::JsonRejection,
) -> crate::answer::Answer {
    if rejection.status() == StatusCode::PAYLOAD_TOO_LARGE {
        return crate::answer::Answer::new(
            dux_core::answer::Reason::TooLarge,
            "The request body is larger than this route takes. Make it smaller and send it again.",
        );
    }
    unreadable_request(&rejection.body_text())
}

/// A JSON body [`DuxJson`] already read as a value, read as `T` by a route
/// that looks at something else first; one that does not fit `T` is answered
/// as [`DuxJson`] answers it.
pub(crate) fn body_as<T: serde::de::DeserializeOwned>(
    value: serde_json::Value,
) -> Result<T, RouteRejection> {
    serde_json::from_value(value).map_err(|error| {
        unreadable_request(&error.to_string())
            .into_response()
            .into()
    })
}

/// 400 `invalid` for a request body or query axum could not read, saying why.
/// It says nothing of whether anything changed: both serve reads as well as
/// changes.
fn unreadable_request(why: &str) -> crate::answer::Answer {
    let why = why.trim_end_matches('.');
    crate::answer::Answer::new(
        dux_core::answer::Reason::Invalid,
        format!("dux could not read the request: {why}. Fix the request and send it again."),
    )
}

/// A request's path parameters; one that cannot be decoded is answered 400 `invalid`.
#[derive(Debug)]
pub struct DuxPath<T>(pub T);

impl<T, S> axum::extract::FromRequestParts<S> for DuxPath<T>
where
    axum::extract::Path<T>:
        axum::extract::FromRequestParts<S, Rejection = axum::extract::rejection::PathRejection>,
    S: Send + Sync,
{
    type Rejection = crate::answer::Answer;

    async fn from_request_parts(
        parts: &mut axum::http::request::Parts,
        state: &S,
    ) -> Result<Self, Self::Rejection> {
        axum::extract::Path::<T>::from_request_parts(parts, state)
            .await
            .map(|axum::extract::Path(value)| Self(value))
            .map_err(|rejection| {
                crate::answer::Answer::new(
                    dux_core::answer::Reason::Invalid,
                    format!(
                        "Invalid path parameter: {}.",
                        rejection.body_text().trim_end_matches('.')
                    ),
                )
            })
    }
}

/// A request's query; one that cannot be read is answered 400 `invalid`.
#[derive(Debug)]
pub struct DuxQuery<T>(pub T);

impl<T, S> axum::extract::FromRequestParts<S> for DuxQuery<T>
where
    T: serde::de::DeserializeOwned,
    S: Send + Sync,
{
    type Rejection = crate::answer::Answer;

    async fn from_request_parts(
        parts: &mut axum::http::request::Parts,
        state: &S,
    ) -> Result<Self, Self::Rejection> {
        match axum::extract::Query::<T>::from_request_parts(parts, state).await {
            Ok(axum::extract::Query(value)) => Ok(Self(value)),
            Err(rejection) => Err(unreadable_request(&rejection.body_text())),
        }
    }
}

pub(crate) async fn require_configured_provider(
    engine: &EngineHandle,
    provider: &str,
    reason: dux_core::answer::Reason,
    not_tried: Vec<String>,
    not_attempted: Option<&str>,
) -> Result<(), Box<crate::answer::Answer>> {
    let others = not_attempted.map_or_default(|others| format!(" Not attempted: {others}."));
    match engine
        .bootstrap()
        .await
        .map(|bootstrap| bootstrap.available_providers.iter().any(|p| p == provider))
    {
        Ok(true) => Ok(()),
        Ok(false) => Err(Box::new(
            crate::answer::Answer::prose(
                reason,
                dux_core::provider::provider_not_configured(provider),
            )
            .field("provider")
            .not_tried(not_tried)
            .with_sentence(&others),
        )),
        Err(unanswered) => Err(Box::new(
            crate::answer::Answer::from(unanswered)
                .field("provider")
                .not_tried(not_tried)
                .with_sentence(&others),
        )),
    }
}

/// `the a`, `the a and b`, `the a, b and c`; `None` for no settings.
pub(crate) fn the_settings(settings: &[&str]) -> Option<String> {
    match settings {
        [] => None,
        [one] => Some(format!("the {one}")),
        [init @ .., last] => Some(format!("the {} and {last}", init.join(", "))),
    }
}

/// Read the optional `Idempotency-Key` request header, trimmed and non-empty.
pub fn idempotency_key(headers: &HeaderMap) -> Option<String> {
    headers
        .get(IDEMPOTENCY_KEY_HEADER)
        .and_then(|v| v.to_str().ok())
        .map(str::trim)
        .filter(|k| !k.is_empty())
        .map(std::string::ToString::to_string)
}

/// Whether a `:id` path segment is within the length bound. Counts characters, not
/// bytes, so a multi-byte id is not rejected early by its UTF-8 length.
pub fn id_within_bound(id: &str) -> bool {
    id.chars().count() <= MAX_ID_LEN
}

/// A `u32` count or limit from the config as a `usize`, exactly: every target
/// dux builds for has a `usize` at least 32 bits wide.
pub(crate) fn usize_from_u32(n: u32) -> usize {
    usize::try_from(n).unwrap_or(usize::MAX)
}

/// A `usize` as a `u64`, exactly: no target dux builds for has a `usize` wider
/// than 64 bits.
pub(crate) fn u64_from_usize(n: usize) -> u64 {
    u64::try_from(n).unwrap_or(u64::MAX)
}

/// What an `Idempotency-Key` points at.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum Remembered {
    /// The id of the agent or project the create made when it was answered.
    Made(String),
    /// The id of the operation record the create was answered with, kept by
    /// the engine for exactly as long as the key lives.
    Record(String),
}

/// What the cache holds for a key: what a request under it was answered
/// with, that a request under it is being taken now (the hold's token), or
/// that one was taken and its outcome is not known under the key.
#[derive(Clone, Debug, PartialEq, Eq)]
enum Held {
    Answered(Remembered),
    Taking(u64),
    Unknown,
}

/// What [`IdempotencyCache::claim`] found for a key.
pub(crate) enum Claimed {
    /// Nothing: this request takes the key until its [`KeyClaim`] drops.
    Mine(KeyClaim),
    /// What an earlier request under the key was answered with.
    Answered(Remembered),
    /// An earlier request under the key is being taken now.
    Taking,
    /// An earlier request under the key was taken and its outcome is not
    /// known under the key.
    Unknown,
}

/// A request's hold on its key. Dropped before the request is handed to the
/// engine, it frees the key; dropped after, without recording what it was
/// answered with, it leaves the key held with its outcome not known. It only
/// ever changes its own hold.
pub(crate) struct KeyClaim {
    cache: Arc<IdempotencyCache>,
    key: String,
    token: u64,
    dispatched: bool,
}

impl KeyClaim {
    /// The request is being handed to the engine: from here on, dux may have
    /// taken its work.
    pub(crate) fn dispatching(&mut self) {
        self.dispatched = true;
    }

    /// Free the key: dux did not take the work.
    pub(crate) fn release(mut self) {
        self.dispatched = false;
    }

    /// Record the id of what the create made, for [`IDEMPOTENCY_TTL`] from now.
    pub(crate) fn record_made(self, id: String) {
        self.answer(Remembered::Made(id), Instant::now() + IDEMPOTENCY_TTL);
    }

    /// Record the id of the operation record the create was answered with,
    /// until `until`: the deadline the engine kept that record to from the
    /// moment it opened, so the key never outlives the record.
    pub(crate) fn record_operation(self, record: &str, until: Instant) {
        self.answer(Remembered::Record(record.to_string()), until);
    }

    /// Put `remembered` in place of this request's hold, or in the key's
    /// empty place when the hold ran out; never over another request's hold.
    fn answer(&self, remembered: Remembered, until: Instant) {
        let mut map = self.cache.lock();
        let own_or_free = match map.get(&self.key) {
            None => true,
            Some((Held::Taking(token), _)) => *token == self.token,
            Some((Held::Answered(_) | Held::Unknown, _)) => false,
        };
        if own_or_free {
            map.insert(self.key.clone(), (Held::Answered(remembered), until));
        }
    }
}

impl Drop for KeyClaim {
    fn drop(&mut self) {
        let mut map = self.cache.lock();
        let Some((held, _)) = map.get_mut(&self.key) else {
            return;
        };
        if *held != Held::Taking(self.token) {
            return;
        }
        if self.dispatched {
            *held = Held::Unknown;
        } else {
            map.remove(&self.key);
        }
    }
}

/// Records `Idempotency-Key -> ` what the create made or the record it was
/// answered with, until a deadline, so a retried create answers the same one,
/// and holds a key while a request under it is taken; expired entries are
/// pruned lazily on read.
#[derive(Default)]
pub(crate) struct IdempotencyCache {
    entries: Mutex<HashMap<String, (Held, Instant)>>,
    next_token: std::sync::atomic::AtomicU64,
}

impl IdempotencyCache {
    pub(crate) fn new() -> Self {
        Self::default()
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, HashMap<String, (Held, Instant)>> {
        self.entries
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    /// Take `key` for this request when nothing holds it, in the same step as
    /// looking, so two requests sent at once under one key never both take it;
    /// prunes expired entries under the lock so one-shot keys cannot grow the map.
    pub(crate) fn claim(self: &Arc<Self>, key: &str) -> Claimed {
        self.claim_at(key, Instant::now())
    }

    fn claim_at(self: &Arc<Self>, key: &str, now: Instant) -> Claimed {
        let mut map = self.lock();
        map.retain(|_, (_, until)| now < *until);
        match map.get(key) {
            Some((Held::Answered(remembered), _)) => Claimed::Answered(remembered.clone()),
            Some((Held::Taking(_), _)) => Claimed::Taking,
            Some((Held::Unknown, _)) => Claimed::Unknown,
            None => {
                let token = self
                    .next_token
                    .fetch_add(1, std::sync::atomic::Ordering::Relaxed);
                map.insert(
                    key.to_string(),
                    (Held::Taking(token), now + IDEMPOTENCY_TTL),
                );
                Claimed::Mine(KeyClaim {
                    cache: Arc::clone(self),
                    key: key.to_string(),
                    token,
                    dispatched: false,
                })
            }
        }
    }

    /// Forget that `key` was answered with `remembered`, when what it points
    /// at is gone, so the next [`Self::claim`] takes it; a no-op once the key
    /// points elsewhere.
    pub(crate) fn forget(&self, key: &str, remembered: &Remembered) {
        let mut map = self.lock();
        if map
            .get(key)
            .is_some_and(|(held, _)| matches!(held, Held::Answered(r) if r == remembered))
        {
            map.remove(key);
        }
    }
}

/// The answer to a request whose key an earlier request is still being taken
/// under.
pub(crate) fn key_still_taken() -> Response {
    crate::answer::Answer::new(
        dux_core::answer::Reason::InTheWay,
        "An earlier request with the same idempotency key is still being taken. Wait for its \
         answer, then send this one again if you still need it.",
    )
    .into_response()
}

/// The answer to a request whose key an earlier request was taken under and
/// lost its answer, or was cancelled, after dux took its work.
pub(crate) fn key_outcome_unknown() -> Response {
    crate::answer::Answer::new(
        dux_core::answer::Reason::InTheWay,
        "An earlier request with the same idempotency key was taken, and its outcome is not \
         known under this key. Look at your projects and agents to see whether it was made \
         before you send it again.",
    )
    .into_response()
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A body or query that cannot be read is answered with the reason for an
    /// invalid request, and a body over the limit as too large.
    #[tokio::test]
    async fn a_request_that_cannot_be_read_is_answered_as_invalid() {
        use axum::body::Body;
        use tower::ServiceExt as _;

        #[derive(serde::Deserialize)]
        struct Named {
            name: String,
        }
        #[derive(serde::Deserialize)]
        struct Counted {
            count: u32,
        }
        let app = axum::Router::new()
            .route(
                "/body",
                axum::routing::post(|DuxJson(named): DuxJson<Named>| async move { named.name }),
            )
            .route(
                "/query",
                axum::routing::get(|DuxQuery(counted): DuxQuery<Counted>| async move {
                    counted.count.to_string()
                }),
            )
            .layer(axum::extract::DefaultBodyLimit::max(64));
        let send = |request: axum::http::Request<Body>| {
            let app = app.clone();
            async move {
                let response = app.oneshot(request).await.unwrap();
                let status = response.status();
                let reason = response
                    .headers()
                    .get(dux_core::answer::REASON_HEADER)
                    .map(|value| value.to_str().unwrap().to_string());
                let body = axum::body::to_bytes(response.into_body(), usize::MAX)
                    .await
                    .unwrap();
                (status, reason, String::from_utf8(body.to_vec()).unwrap())
            }
        };
        let post = |content_type: Option<&str>, body: String| {
            let mut request = axum::http::Request::post("/body");
            if let Some(content_type) = content_type {
                request = request.header("content-type", content_type);
            }
            request.body(Body::from(body)).unwrap()
        };
        let json = Some("application/json");

        let (status, reason, body) = send(post(json, r#"{"name":"web"}"#.into())).await;
        assert_eq!(
            (status, reason, body.as_str()),
            (StatusCode::OK, None, "web")
        );
        for (content_type, sent) in [
            (json, "{not json".to_string()),
            (json, r#"{"name":7}"#.to_string()),
            (json, "{}".to_string()),
            (None, r#"{"name":"web"}"#.to_string()),
        ] {
            let (status, reason, body) = send(post(content_type, sent.clone())).await;
            assert_eq!(
                (status, reason.as_deref()),
                (StatusCode::BAD_REQUEST, Some("invalid")),
                "{content_type:?} {sent}"
            );
            let body: serde_json::Value = serde_json::from_str(&body).unwrap();
            assert_eq!(body["error"], "invalid", "{sent}");
            let message = body["message"].as_str().unwrap();
            assert!(
                message.starts_with("dux could not read the request: ")
                    && message.ends_with(". Fix the request and send it again.")
                    && !message.contains("changed"),
                "{sent}: {body}"
            );
        }
        let (status, reason, body) =
            send(post(json, format!(r#"{{"name":"{}"}}"#, "x".repeat(100)))).await;
        assert_eq!(
            (status, reason.as_deref()),
            (StatusCode::PAYLOAD_TOO_LARGE, Some("too-large"))
        );
        let body: serde_json::Value = serde_json::from_str(&body).unwrap();
        assert_eq!(
            body["message"],
            "The request body is larger than this route takes. Make it smaller and send it \
             again."
        );

        let get = |uri: &str| axum::http::Request::get(uri).body(Body::empty()).unwrap();
        let (status, reason, body) = send(get("/query?count=3")).await;
        assert_eq!((status, reason, body.as_str()), (StatusCode::OK, None, "3"));
        for uri in ["/query?count=many", "/query"] {
            let (status, reason, body) = send(get(uri)).await;
            assert_eq!(
                (status, reason.as_deref()),
                (StatusCode::BAD_REQUEST, Some("invalid")),
                "{uri}"
            );
            assert!(!body.contains("changed"), "{uri}: {body}");
        }
    }

    /// A move is answered as changed by the refusal's type, never by its words.
    #[test]
    fn only_a_stale_order_refusal_answers_changed() {
        let worded_alike = refusal(crate::engine_actor::WireError::from(
            dux_core::wire::StaleOrder.to_string(),
        ));
        assert_eq!(worded_alike.status(), StatusCode::UNPROCESSABLE_ENTITY);
        assert_eq!(
            worded_alike.headers()[dux_core::answer::REASON_HEADER],
            "refused"
        );
        let typed = refusal(crate::engine_actor::WireError::of(&anyhow::Error::new(
            dux_core::wire::StaleOrder,
        )));
        assert_eq!(typed.status(), StatusCode::CONFLICT);
        assert_eq!(typed.headers()[dux_core::answer::REASON_HEADER], "changed");
    }

    /// A change something running holds is answered in the way, naming the
    /// record of what holds it when the engine names one.
    #[test]
    fn a_change_held_by_a_running_change_names_its_record() {
        let held = |not_made| {
            error_outcome(WireCommandOutcome {
                status: Some(dux_core::wire::WireStatus::new(
                    "warning",
                    "Pull already in progress for this worktree.",
                )),
                not_made: Some(not_made),
                ..WireCommandOutcome::default()
            })
        };
        let named = held(dux_core::wire::NotMade::HeldBy {
            operation: "op-7".to_string(),
        });
        assert_eq!(named.status(), StatusCode::CONFLICT);
        assert_eq!(
            named.headers()[dux_core::answer::REASON_HEADER],
            "in-the-way"
        );
        assert_eq!(
            named.headers()[dux_core::client::stated::OPERATION_HEADER],
            "op-7"
        );
        let unnamed = held(dux_core::wire::NotMade::InTheWay);
        assert_eq!(unnamed.status(), StatusCode::CONFLICT);
        assert_eq!(
            unnamed
                .headers()
                .get(dux_core::client::stated::OPERATION_HEADER),
            None
        );
    }

    /// A change dux accepted whose record cannot be found is accepted without
    /// it, as the configuration routes answer it, never as dux's failure; one
    /// whose record is there is accepted with it, named in `x-dux-operation`.
    #[test]
    fn an_accepted_change_answers_its_record_or_says_it_has_none() {
        use dux_core::client::stated::{
            ACCEPTED_HEADER, ACCEPTED_WITHOUT_RECORD, OPERATION_HEADER,
        };
        let followed =
            |record: Option<dux_core::operations::OperationView>| operation_accepted(&record);
        for missing in [ticket_accepted(&std::sync::OnceLock::new()), followed(None)] {
            assert_eq!(missing.status(), StatusCode::ACCEPTED);
            assert_eq!(missing.headers()[ACCEPTED_HEADER], ACCEPTED_WITHOUT_RECORD);
            assert!(
                missing
                    .headers()
                    .get(dux_core::answer::REASON_HEADER)
                    .is_none()
            );
        }
        let view = dux_core::operations::OperationView {
            id: "op-3".to_string(),
            kind: dux_core::operations::OperationKind::AgentDelete,
            state: dux_core::operations::OperationState::Running,
            message: String::new(),
            segments: None,
            created: Vec::new(),
            removed: Vec::new(),
            parts: Vec::new(),
            reason: None,
        };
        let ticket = std::sync::OnceLock::new();
        ticket.set(view.clone()).unwrap();
        for found in [
            ticket_accepted(&ticket),
            followed(Some(view.clone())),
            operation_accepted(&view),
        ] {
            assert_eq!(found.status(), StatusCode::ACCEPTED);
            assert_eq!(found.headers()[OPERATION_HEADER], "op-3");
            assert_eq!(
                found.headers()[axum::http::header::LOCATION],
                "/api/v1/operations/op-3"
            );
        }
    }

    #[test]
    fn config_counts_and_sizes_convert_without_losing_their_top_values() {
        assert_eq!(usize_from_u32(u32::MAX), 4_294_967_295);
        assert_eq!(u64_from_usize(usize::MAX), u64::MAX);
    }

    /// A request names its browser tab's events connection to be exempt from
    /// that tab's own attachments, and it is only when that connection came
    /// from the request's own address.
    #[test]
    fn a_request_is_its_tabs_own_only_from_the_tabs_address() {
        let attachments = dux_core::attachments::Attachments::default();
        attachments.register(
            "e1",
            dux_core::attachments::ConnectionFacts {
                surface: dux_core::attachments::Surface::Browser,
                device: None,
                address: Some("10.0.0.1".parse().unwrap()),
                verified: false,
                events: true,
                browser: None,
            },
            None,
        );
        let now = std::time::Instant::now();
        let tab = StatusScope::Connection("e1".to_string());
        let at = |address: &str| Some(address.parse().unwrap());
        assert_eq!(
            exempt_requester(&attachments, &tab, at("10.0.0.1"), now),
            Some("e1".to_string())
        );
        assert_eq!(
            exempt_requester(&attachments, &tab, at("10.0.0.2"), now),
            None
        );
        assert_eq!(exempt_requester(&attachments, &tab, None, now), None);
        assert_eq!(
            exempt_requester(&attachments, &StatusScope::All, at("10.0.0.1"), now),
            None
        );
    }

    fn header_map_with(name: &'static str, value: &str) -> HeaderMap {
        let mut h = HeaderMap::new();
        h.insert(name, value.parse().unwrap());
        h
    }

    #[test]
    fn scope_from_headers_maps_connection_id() {
        let reg = ConnectionRegistry::default();
        reg.insert("conn-7".into(), ConnClass::Events);
        let mut h = HeaderMap::new();
        assert_eq!(scope_from_headers(&h, &reg), StatusScope::All);
        h.insert(CONNECTION_ID_HEADER, "  ".parse().unwrap());
        assert_eq!(
            scope_from_headers(&h, &reg),
            StatusScope::All,
            "blank → All"
        );
        h.insert(CONNECTION_ID_HEADER, "conn-7".parse().unwrap());
        assert_eq!(
            scope_from_headers(&h, &reg),
            StatusScope::Connection("conn-7".to_string())
        );
    }

    #[test]
    fn unknown_connection_id_falls_back_to_all_scope() {
        let reg = ConnectionRegistry::default();
        let headers = header_map_with(CONNECTION_ID_HEADER, "does-not-exist");
        assert!(matches!(
            scope_from_headers(&headers, &reg),
            StatusScope::All
        ));
    }

    #[test]
    fn live_connection_id_scopes_to_that_connection() {
        let reg = ConnectionRegistry::default();
        reg.insert("conn-1".into(), ConnClass::Events);
        let headers = header_map_with(CONNECTION_ID_HEADER, "conn-1");
        assert!(
            matches!(scope_from_headers(&headers, &reg), StatusScope::Connection(id) if id == "conn-1")
        );
    }

    /// An Events-class id in the header resolves to a Connection scope.
    #[test]
    fn events_class_id_scopes_to_connection() {
        let reg = ConnectionRegistry::default();
        reg.insert("ev-1".into(), ConnClass::Events);
        let headers = header_map_with(CONNECTION_ID_HEADER, "ev-1");
        assert!(
            matches!(scope_from_headers(&headers, &reg), StatusScope::Connection(id) if id == "ev-1"),
            "events-class id must produce a Connection scope"
        );
    }

    /// A PTY-class id (`AgentPty` or `TerminalPty`) must fall back to All: PTY
    /// connection ids are never disclosed to clients and must not scope toasts.
    #[test]
    fn pty_class_id_falls_back_to_all_scope() {
        let reg = ConnectionRegistry::default();
        reg.insert("pty-1".into(), ConnClass::AgentPty);
        reg.insert("pty-2".into(), ConnClass::TerminalPty);

        let h1 = header_map_with(CONNECTION_ID_HEADER, "pty-1");
        assert_eq!(
            scope_from_headers(&h1, &reg),
            StatusScope::All,
            "AgentPty id must fall back to All"
        );
        let h2 = header_map_with(CONNECTION_ID_HEADER, "pty-2");
        assert_eq!(
            scope_from_headers(&h2, &reg),
            StatusScope::All,
            "TerminalPty id must fall back to All"
        );
    }

    /// An id longer than `MAX_ID_LEN` characters must fall back to All without a
    /// registry lookup.
    #[test]
    fn over_long_id_falls_back_to_all_scope() {
        let reg = ConnectionRegistry::default();
        let long_id = "x".repeat(MAX_ID_LEN + 1);
        // Even if registered, the length guard rejects it first.
        reg.insert(long_id.clone(), ConnClass::Events);
        let headers = header_map_with(CONNECTION_ID_HEADER, &long_id);
        assert_eq!(
            scope_from_headers(&headers, &reg),
            StatusScope::All,
            "an id exceeding MAX_ID_LEN must fall back to All"
        );
    }

    /// The gauge counts Events sockets and nothing else: a PTY socket is a second
    /// connection from a tab that is already counted, so counting those would
    /// report three for one browser.
    #[test]
    fn the_events_gauge_counts_only_events_connections() {
        let gauge = Arc::new(AtomicUsize::new(0));
        let reg = ConnectionRegistry::with_events_gauge(Arc::clone(&gauge));
        assert_eq!(reg.browsers_count(), 0, "nothing connected yet");

        reg.insert("tab-1".into(), ConnClass::Events);
        reg.insert("tab-1-pty".into(), ConnClass::AgentPty);
        reg.insert("tab-1-term".into(), ConnClass::TerminalPty);
        assert_eq!(reg.browsers_count(), 1, "one browser tab, three sockets");
        assert_eq!(
            gauge.load(Ordering::Relaxed),
            1,
            "the shared gauge is what the terminal UI reads, so it must agree"
        );

        reg.insert("tab-2".into(), ConnClass::Events);
        assert_eq!(reg.browsers_count(), 2);

        reg.remove("tab-1-pty");
        assert_eq!(
            reg.browsers_count(),
            2,
            "a PTY socket closing changes nothing"
        );
        reg.remove("tab-1");
        assert_eq!(reg.browsers_count(), 1, "the tab left");
        reg.remove("tab-1");
        assert_eq!(
            reg.browsers_count(),
            1,
            "removing an id twice must not underflow the count"
        );
        reg.remove("tab-2");
        assert_eq!(reg.browsers_count(), 0);
        assert_eq!(gauge.load(Ordering::Relaxed), 0);
    }

    /// The two arms that exist because a double count would be permanent, unlike a
    /// missed one: re-registering an id must not add a second time, and an id
    /// changing class must move the count with it.
    ///
    /// Server-minted UUIDs mean neither should ever happen, which is exactly why
    /// neither would be noticed without a test.
    #[test]
    fn re_registering_a_connection_id_neither_double_counts_nor_strands_a_count() {
        let reg = ConnectionRegistry::default();
        reg.insert("tab-1".into(), ConnClass::Events);
        reg.insert("tab-1".into(), ConnClass::Events);
        assert_eq!(
            reg.browsers_count(),
            1,
            "the same id registered twice is still one connection"
        );

        reg.insert("tab-1".into(), ConnClass::AgentPty);
        assert_eq!(
            reg.browsers_count(),
            0,
            "an id that stopped being an Events connection must stop being counted"
        );

        reg.insert("tab-1".into(), ConnClass::Events);
        assert_eq!(
            reg.browsers_count(),
            1,
            "and counted again when it comes back"
        );
        reg.remove("tab-1");
        assert_eq!(reg.browsers_count(), 0);
    }

    /// A registry nobody handed a gauge to still counts, so every existing serve
    /// path keeps working and the count is never a special case.
    #[test]
    fn a_registry_without_a_shared_gauge_still_counts() {
        let reg = ConnectionRegistry::default();
        reg.insert("tab-1".into(), ConnClass::Events);
        assert_eq!(reg.browsers_count(), 1);
    }

    fn browser_id(raw: &str) -> dux_core::attachments::BrowserId {
        dux_core::attachments::BrowserId::parse(raw).expect("a well-formed browser id")
    }

    /// The count is browsers, not tabs: two tabs of one browser profile are one
    /// browser, a second browser is a second one, and the browser leaves the
    /// count only when its last tab closes.
    #[test]
    fn tabs_of_one_browser_count_once_and_a_second_browser_counts_again() {
        let gauge = Arc::new(AtomicUsize::new(0));
        let reg = ConnectionRegistry::with_events_gauge(Arc::clone(&gauge));
        let laptop = browser_id("aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa");
        let phone = browser_id("bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb");

        reg.insert_events("tab-1".into(), Some(&laptop), None);
        reg.insert_events("tab-2".into(), Some(&laptop), None);
        reg.insert("tab-2-pty".into(), ConnClass::AgentPty);
        assert_eq!(reg.browsers_count(), 1, "two tabs of one browser");
        assert_eq!(gauge.load(Ordering::Relaxed), 1, "the gauge agrees");

        reg.insert_events("tab-3".into(), Some(&phone), None);
        assert_eq!(reg.browsers_count(), 2, "a second browser");

        reg.remove("tab-1");
        assert_eq!(reg.browsers_count(), 2, "the laptop still has a tab open");
        reg.remove("tab-2");
        assert_eq!(reg.browsers_count(), 1, "the laptop's last tab closed");
        reg.remove("tab-3");
        assert_eq!(gauge.load(Ordering::Relaxed), 0);
    }

    /// A tab that named no browser (old page, no storage, a malformed id the
    /// socket dropped) is a browser of its own, never folded into another one.
    #[test]
    fn a_tab_with_no_browser_id_counts_on_its_own() {
        let reg = ConnectionRegistry::default();
        let laptop = browser_id("aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa");
        reg.insert_events("tab-1".into(), Some(&laptop), None);
        reg.insert_events("tab-2".into(), None, None);
        reg.insert_events("tab-3".into(), None, None);
        assert_eq!(reg.browsers_count(), 3);
    }

    /// A reconnect opens its new socket while the lost one may still be waiting
    /// to be reaped; naming the lost one (`?after=`) keeps that one browser.
    #[test]
    fn a_reconnect_naming_its_lost_connection_is_not_a_second_browser() {
        let reg = ConnectionRegistry::default();
        let laptop = browser_id("aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa");
        reg.insert_events("old".into(), Some(&laptop), None);
        reg.insert_events("new".into(), Some(&laptop), Some("old"));
        assert_eq!(reg.browsers_count(), 1, "same browser id");

        // With no browser id, the succession alone keeps it one browser.
        reg.insert_events("bare-old".into(), None, None);
        reg.insert_events("bare-new".into(), None, Some("bare-old"));
        assert_eq!(reg.browsers_count(), 2);
        reg.remove("bare-old");
        assert_eq!(reg.browsers_count(), 2, "the successor still counts");
        reg.remove("bare-new");
        assert_eq!(reg.browsers_count(), 1);

        // Naming a connection that is not there inherits nothing.
        reg.insert_events("stray".into(), None, Some("gone"));
        assert_eq!(reg.browsers_count(), 2);
    }

    #[test]
    fn registry_insert_remove_contains() {
        let reg = ConnectionRegistry::default();
        assert!(!reg.contains("a"));
        assert_eq!(reg.class_of("a"), None);

        reg.insert("a".into(), ConnClass::Events);
        reg.insert("b".into(), ConnClass::AgentPty);
        reg.insert("c".into(), ConnClass::AgentPty);
        assert!(reg.contains("a"));
        assert!(reg.contains("b"));
        assert_eq!(reg.class_of("a"), Some(ConnClass::Events));
        assert_eq!(reg.class_of("b"), Some(ConnClass::AgentPty));
        assert_eq!(reg.class_of("z"), None);

        reg.remove("a");
        assert!(!reg.contains("a"));
        assert_eq!(reg.class_of("a"), None);
        // Removing a never-registered id is a harmless no-op.
        reg.remove("missing");
        assert!(reg.contains("b"));
        assert!(reg.contains("c"));
    }

    #[test]
    fn idempotency_key_is_trimmed_and_nonempty() {
        let mut h = HeaderMap::new();
        assert_eq!(idempotency_key(&h), None);
        h.insert(IDEMPOTENCY_KEY_HEADER, "   ".parse().unwrap());
        assert_eq!(idempotency_key(&h), None);
        h.insert(IDEMPOTENCY_KEY_HEADER, " k1 ".parse().unwrap());
        assert_eq!(idempotency_key(&h), Some("k1".to_string()));
    }

    #[test]
    fn id_bound_counts_chars() {
        assert!(id_within_bound("ok"));
        assert!(id_within_bound(&"x".repeat(MAX_ID_LEN)));
        assert!(!id_within_bound(&"x".repeat(MAX_ID_LEN + 1)));
        // Multi-byte chars count as one each, not by UTF-8 byte length.
        assert!(id_within_bound(&"é".repeat(MAX_ID_LEN)));
    }

    #[test]
    fn idempotency_cache_replays_then_records() {
        let cache = Arc::new(IdempotencyCache::new());
        let Claimed::Mine(claim) = cache.claim("k") else {
            panic!("a fresh key is taken");
        };
        assert!(matches!(cache.claim("k"), Claimed::Taking));
        claim.record_made("s_1".to_string());
        assert!(matches!(
            cache.claim("k"),
            Claimed::Answered(Remembered::Made(id)) if id == "s_1"
        ));
        let Claimed::Mine(other) = cache.claim("other") else {
            panic!("another key is free");
        };
        drop(other);
        assert!(matches!(cache.claim("other"), Claimed::Mine(_)));
    }

    /// A hold dropped once its request was handed to the engine leaves the
    /// key taken with its outcome not known; one released for work dux did
    /// not take frees the key.
    #[test]
    fn a_dispatched_hold_keeps_its_key_unless_released() {
        let cache = Arc::new(IdempotencyCache::new());
        let Claimed::Mine(mut lost) = cache.claim("lost") else {
            panic!("a fresh key is taken");
        };
        lost.dispatching();
        drop(lost);
        assert!(matches!(cache.claim("lost"), Claimed::Unknown));
        let Claimed::Mine(mut refused) = cache.claim("refused") else {
            panic!("a fresh key is taken");
        };
        refused.dispatching();
        refused.release();
        assert!(matches!(cache.claim("refused"), Claimed::Mine(_)));
    }

    /// A request whose hold outlived the key's time and was pruned, once a
    /// second request took the key, ends without freeing that second hold.
    #[test]
    fn a_hold_that_outlived_its_time_never_frees_the_next_requests_hold() {
        let cache = Arc::new(IdempotencyCache::new());
        let start = Instant::now();
        let Claimed::Mine(first) = cache.claim_at("k", start) else {
            panic!("a fresh key is taken");
        };
        let later = start + IDEMPOTENCY_TTL + Duration::from_secs(1);
        let Claimed::Mine(second) = cache.claim_at("k", later) else {
            panic!("a hold past its time frees the key");
        };
        drop(first);
        assert!(matches!(cache.claim_at("k", later), Claimed::Taking));
        drop(second);
    }

    #[tokio::test]
    async fn claim_destructive_refusal_never_repeats_the_path_or_doubles_instructions() {
        use axum::response::IntoResponse;
        use dux_core::worktree_ops::{
            ClaimRefused, OverlappingOperation, WorktreeOpKind, WorktreeOps,
        };

        async fn answer_message(target: &std::path::Path, refused: &ClaimRefused) -> String {
            let response = claim_destructive_refusal("delete", target, refused).into_response();
            assert_eq!(response.status(), StatusCode::CONFLICT);
            let bytes = axum::body::to_bytes(response.into_body(), usize::MAX)
                .await
                .unwrap();
            let body: serde_json::Value = serde_json::from_slice(&bytes).unwrap();
            body["message"].as_str().unwrap().to_string()
        }

        let target = std::path::PathBuf::from("/tmp/wt/same-target");
        let parent = std::path::PathBuf::from("/tmp/wt");

        // 1. Live claim refusal against an announced removal on the exact same path.
        let ops = WorktreeOps::new();
        let _removal = ops.announce_removal(&target);
        let refused = ops
            .claim_for_destructive_as(&target, Duration::ZERO, "a delete")
            .unwrap_err();
        let msg = answer_message(&target, &refused).await;
        assert_eq!(msg.matches("/tmp/wt/same-target").count(), 1, "{msg}");
        assert_eq!(msg.to_lowercase().matches("try again").count(), 1, "{msg}");

        // 2. Live claim refusal against an active holder inside the target.
        let ops_hold = WorktreeOps::new();
        let _hold = ops_hold
            .hold(target.join("sub"), WorktreeOpKind::GitChange)
            .unwrap();
        let refused = ops_hold
            .claim_for_destructive_as(&target, Duration::ZERO, "a delete")
            .unwrap_err();
        let msg = answer_message(&target, &refused).await;
        assert_eq!(msg.matches("/tmp/wt/same-target").count(), 1, "{msg}");
        assert_eq!(msg.to_lowercase().matches("try again").count(), 1, "{msg}");

        // 3. Every ClaimRefused variant (including OverlappingWaitExpired, which
        // carries its own instruction by type, never by string search).
        let cases = [
            ClaimRefused::CoveredByRemoval {
                by: None,
                covering: Some(parent.clone()),
            },
            ClaimRefused::CoveredByRemoval {
                by: Some("an editor delete or move"),
                covering: None,
            },
            ClaimRefused::CoveredByRemoval {
                by: Some("an editor delete or move"),
                covering: Some(parent.clone()),
            },
            ClaimRefused::OverlappingWaitExpired {
                overlap: OverlappingOperation::Removal(parent.clone()),
                wait: Duration::from_secs(5),
            },
            ClaimRefused::OverlappingWaitExpired {
                overlap: OverlappingOperation::Destructive {
                    by: "an editor delete or move",
                    path: None,
                },
                wait: Duration::from_secs(5),
            },
            ClaimRefused::OverlappingWaitExpired {
                overlap: OverlappingOperation::Destructive {
                    by: "an editor delete or move",
                    path: Some(parent.clone()),
                },
                wait: Duration::from_secs(5),
            },
            ClaimRefused::OverlappingWaitExpired {
                overlap: OverlappingOperation::Other,
                wait: Duration::from_secs(5),
            },
        ];
        for refused in cases {
            let msg = answer_message(&target, &refused).await;
            assert_eq!(
                msg.matches("/tmp/wt/same-target").count(),
                1,
                "{refused:?} => {msg}"
            );
            assert_eq!(
                msg.to_lowercase().matches("try again").count(),
                1,
                "{refused:?} => {msg}"
            );
        }
    }

    #[tokio::test]
    async fn invalid_utf8_path_parameter_answers_invalid() {
        use tower::ServiceExt;
        let (_tmp, app) = crate::test_support::router_no_auth();
        let resp = app
            .oneshot(
                axum::http::Request::get("/api/v1/sessions/%FF")
                    .body(axum::body::Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(resp.status(), StatusCode::BAD_REQUEST);
        assert_eq!(
            resp.headers()
                .get(dux_core::answer::REASON_HEADER)
                .and_then(|v| v.to_str().ok()),
            Some("invalid")
        );
        let bytes = axum::body::to_bytes(resp.into_body(), usize::MAX)
            .await
            .unwrap();
        let body: serde_json::Value = serde_json::from_slice(&bytes).unwrap();
        assert_eq!(body["error"], "invalid");
    }

    /// The `423` for a change to a row another device drives, and for a write
    /// that lands in a driven folder, draws the driving device and the agent as
    /// chips, as the engine's sentence builds them.
    #[tokio::test]
    async fn a_driven_refusal_keeps_the_driver_and_the_agent_as_chips() {
        use dux_core::engine::RowChange;
        use dux_core::prose::ProseSegment;
        use dux_core::pty_owners::{ResizeIntent, RowKey};

        const CHROME: &str = "Mozilla/5.0 (X11; Linux x86_64) AppleWebKit/537.36 (KHTML, like Gecko) \
                              Chrome/140.0 Safari/537.36";

        let tmp = dux_core::test_scratch::ScratchDir::new();
        let root = tmp.path().to_path_buf();
        std::fs::create_dir_all(root.join("worktrees")).unwrap();
        std::fs::create_dir_all(root.join("s1")).unwrap();
        {
            let store =
                dux_core::storage::SessionStore::open(&root.join("sessions.sqlite3")).unwrap();
            let mut agent = crate::test_support::sample_agent("s1");
            if let dux_core::model::AgentWorkspace::Managed(managed) = &mut agent.workspace {
                managed.worktree_path = root.join("s1").to_string_lossy().into_owned();
            }
            store.create_session(&agent).unwrap();
        }
        let engine = crate::test_support::unstarted_test_engine(&root);
        let handle = crate::test_support::spawn_test_engine(engine, &tmp);
        let owners = handle.pty_input_owners();
        owners.join_row("s1-slot", RowKey::Agent("s1".to_string()));
        owners.claim_for_resize(
            "s1-slot",
            7,
            ResizeIntent::TakeOver {
                expected_owner: None,
            },
            Some(CHROME),
            |_| {},
        );

        let read = |response: Response| async move {
            assert_eq!(response.status(), StatusCode::LOCKED);
            assert_eq!(
                response.headers()[dux_core::answer::REASON_HEADER],
                "driven"
            );
            let bytes = axum::body::to_bytes(response.into_body(), usize::MAX)
                .await
                .unwrap();
            let body: serde_json::Value = serde_json::from_slice(&bytes).unwrap();
            let segments: Vec<ProseSegment> =
                serde_json::from_value(body["segments"].clone()).expect("the sentence's parts");
            assert_eq!(
                dux_core::prose::Prose::from_segments(segments.clone()).plain(),
                body["message"].as_str().expect("a message"),
                "the chips spell the sentence the answer says: {body}"
            );
            segments
        };
        let chip = |segments: &[ProseSegment], name: &str| {
            segments.iter().any(
                |segment| matches!(segment, ProseSegment::Name { name: spelled, .. } if spelled == name),
            )
        };

        let named = handle
            .admit_write(RowChange::Agent("s1".to_string()))
            .await
            .expect_err("another device drives the row");
        let segments = read(named.into_response()).await;
        assert!(chip(&segments, "Chrome on Linux"), "{segments:?}");

        let folders = handle
            .admit_write(RowChange::NoRow)
            .await
            .expect("a write that names no row is admitted");
        let driven = check_landing(folders, vec![root.join("s1").join("f.txt")], Landing::At)
            .await
            .expect_err("a target lands in the agent's folder");
        let segments = read(answered_landing_error(driven).into_response()).await;
        assert!(chip(&segments, "Chrome on Linux"), "{segments:?}");
        assert!(chip(&segments, "s1-title"), "{segments:?}");
    }
}
