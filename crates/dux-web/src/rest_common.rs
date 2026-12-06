//! Shared helpers for the REST action routes: connection-scoped status, id
//! length-bounding, awaiting an asynchronously created resource, and the create
//! idempotency cache. A create answers `201` when the resource surfaces inside the
//! await window, `422` when its operation fails first, and `202` with [`Accepted`].

use std::collections::HashMap;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use axum::http::{HeaderMap, StatusCode};
use axum::response::{IntoResponse, Response};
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

/// How long a created resource's id stays addressable under its `Idempotency-Key`, so
/// a retry returns the same resource; short enough that a reused key does not collide.
pub const IDEMPOTENCY_TTL: Duration = Duration::from_secs(600);

/// How long a create waits before replying `202` with the operation id; only a
/// still-running create reaches the end, since a failure answers `422` at once.
pub const CREATE_AWAIT_TIMEOUT: Duration = Duration::from_secs(20);

/// Longer await window for the from-PR create, which does a `gh pr view` network
/// round trip before the worktree and PTY work start.
pub const FROM_PR_CREATE_AWAIT_TIMEOUT: Duration = Duration::from_secs(60);

/// The `202` body: the keyed status op id, or `null` when the dispatch minted none.
/// On the from-PR create it names the PR-lookup op, not the create.
#[derive(serde::Serialize)]
pub(crate) struct Accepted {
    pub(crate) op_id: Option<String>,
}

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
        .filter(|id| id.chars().count() <= MAX_ID_LEN)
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

/// The 500 for a blocking task that panicked or was cancelled, naming the task.
pub fn blocking_failed(what: &str, error: &tokio::task::JoinError) -> Response {
    (
        StatusCode::INTERNAL_SERVER_ERROR,
        format!("{what} task failed: {error}"),
    )
        .into_response()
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

/// The refusal a create or delete whose outcome came back as an error status
/// rather than an engine error stands for, said in the status's sentence, by
/// why the engine says it was not made. One it gives no why for is a failure.
pub(crate) fn not_made(outcome: WireCommandOutcome) -> crate::engine_actor::WireError {
    use dux_core::answer::Reason;
    use dux_core::wire::NotMade;
    let mut operation = None;
    let reason = match outcome.not_made {
        Some(NotMade::Refused) => Reason::Refused,
        Some(NotMade::InTheWay) => Reason::InTheWay,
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
        operation,
        segments: segments.map(Vec::into_boxed_slice),
        ..message.into()
    }
}

/// The answer to a delete whose outcome came back as an error status rather
/// than an engine error: see [`not_made`].
pub(crate) fn error_outcome(outcome: WireCommandOutcome) -> Response {
    refusal(not_made(outcome))
}

/// Map a delete command's accepted, soft-refused, and hard-error outcomes.
pub(crate) fn delete_wire_response(
    result: Result<WireCommandOutcome, crate::engine_actor::WireFailure>,
) -> Response {
    match result {
        Ok(outcome) if outcome_is_error(&outcome) => error_outcome(outcome),
        Ok(_) => StatusCode::NO_CONTENT.into_response(),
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

/// `202 Accepted`, a `Location` naming the record, and the record itself: the snapshot
/// the engine handed back rather than a fresh read, so a record already retired still answers.
pub(crate) fn operation_accepted(record: &dux_core::operations::OperationView) -> Response {
    let location = format!("/api/v1/operations/{}", record.id);
    (
        StatusCode::ACCEPTED,
        [(axum::http::header::LOCATION, location)],
        axum::Json(record),
    )
        .into_response()
}

/// [`operation_accepted`] from the record the engine left in an
/// [`crate::engine_actor::OperationTicket`]'s slot.
pub(crate) fn ticket_accepted(
    record: &std::sync::OnceLock<dux_core::operations::OperationView>,
) -> Response {
    match record.get() {
        Some(record) => operation_accepted(record),
        None => refusal(crate::engine_actor::WireError::failed(
            crate::engine_actor::MISSING_OPERATION_RECORD,
        )),
    }
}

/// [`delete_wire_response`] for a delete followed as an operation: the same
/// refusals, and the record in place of the bare `204`.
pub(crate) fn delete_operation_response(
    result: Result<
        (WireCommandOutcome, dux_core::operations::OperationView),
        crate::engine_actor::WireFailure,
    >,
) -> Response {
    match result {
        Ok((outcome, _)) if outcome_is_error(&outcome) => error_outcome(outcome),
        Ok((_, record)) => operation_accepted(&record),
        Err(failure) => refusal(failure),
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

/// [`dispatch_guarded`] for a change that keeps no record: the same refusal and
/// force, held for as long as the engine decides.
pub(crate) async fn dispatch_guarded_unrecorded(
    state: &crate::server::AppState,
    command: dux_core::wire::WireCommand,
    headers: &HeaderMap,
    force: &ForceConnectedQuery,
    client: &crate::server::SocketClient,
) -> Result<Result<Guarded, crate::engine_actor::WireFailure>, RouteRejection> {
    dispatch_under_guard(state, command, headers, None, force, client).await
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
        Ok(Ok(guarded)) => match guarded.followed() {
            Ok((_, record)) => operation_accepted(&record),
            Err(missing) => refusal(missing),
        },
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
    /// The change's record, when the client asked to follow it.
    pub(crate) record: Option<dux_core::operations::OperationView>,
}

impl Guarded {
    /// The outcome with its record, as a followed change answers; a followed
    /// change that came back without one is the engine's own failure.
    pub(crate) fn followed(
        self,
    ) -> Result<
        (WireCommandOutcome, dux_core::operations::OperationView),
        crate::engine_actor::WireFailure,
    > {
        match self.record {
            Some(record) => Ok((self.outcome, record)),
            None => Err(crate::engine_actor::WireError::failed(
                crate::engine_actor::MISSING_OPERATION_RECORD,
            )
            .into()),
        }
    }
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

/// The answer to a JSON body axum could not read: 413 `too-large` over the
/// route's body limit, else 400 `invalid`.
fn unreadable_body(rejection: &axum::extract::rejection::JsonRejection) -> crate::answer::Answer {
    if rejection.status() == StatusCode::PAYLOAD_TOO_LARGE {
        return crate::answer::Answer::new(
            dux_core::answer::Reason::TooLarge,
            "The request body is larger than this route takes. Make it smaller and send it again.",
        );
    }
    unreadable_request(&rejection.body_text())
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
) -> Result<(), RouteRejection> {
    match engine
        .bootstrap()
        .await
        .map(|bootstrap| bootstrap.available_providers.iter().any(|p| p == provider))
    {
        Ok(true) => Ok(()),
        Ok(false) => Err((
            StatusCode::BAD_REQUEST,
            dux_core::provider::provider_not_configured(provider),
        )
            .into_response()
            .into()),
        Err(unanswered) => Err(unanswered.into_response().into()),
    }
}

/// `response` carrying what came of a change it could not wholly make, in the
/// headers a program reads; the body stays the sentence the browser shows.
pub(crate) fn with_stated(
    mut response: Response,
    stated: &dux_core::client::stated::Stated,
) -> Response {
    for (name, value) in stated.headers() {
        if let Ok(value) = axum::http::HeaderValue::from_str(&value) {
            response.headers_mut().insert(name, value);
        }
    }
    response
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

/// What a create's await settled on; three outcomes because `Option` would merge a
/// still-running create with one that already failed.
pub(crate) enum AwaitedCreate {
    /// The resource surfaced; its id.
    Resolved(String),
    /// The dispatched operation finaled with an error before the resource
    /// appeared, carrying the final's message.
    Failed(String),
    /// Neither happened inside the window.
    Pending,
}

/// The error final `op_id` has already landed, if any; the status snapshot is a
/// synchronous borrow, and a `busy` under the key means it is still running.
fn failed_op_message(engine: &EngineHandle, op_id: Option<&str>) -> Option<String> {
    let op_id = op_id?;
    engine
        .status_snapshot()
        .into_iter()
        .find(|status| status.key.as_deref() == Some(op_id) && status.tone == "error")
        .map(|status| status.message)
}

/// The `422` reply for a create whose operation failed: the failure's own sentence,
/// the same one the events socket carries.
pub(crate) fn create_failed(message: String) -> Response {
    (StatusCode::UNPROCESSABLE_ENTITY, message).into_response()
}

/// Poll until create op `op_id` resolves to its session id, that op fails, or the
/// timeout elapses; the engine's `op_id -> session_id` record makes it race-free.
pub(crate) async fn await_session_for_op(
    engine: &EngineHandle,
    op_id: String,
    timeout: Duration,
) -> AwaitedCreate {
    let deadline = Instant::now() + timeout;
    loop {
        if let Ok(Some(id)) = engine.created_session_for_op(op_id.clone()).await {
            return AwaitedCreate::Resolved(id);
        }
        if let Some(message) = failed_op_message(engine, Some(&op_id)) {
            return AwaitedCreate::Failed(message);
        }
        if Instant::now() >= deadline {
            return AwaitedCreate::Pending;
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
}

/// `response`, which should be a `202`, stating that the change's
/// `config.toml` write is still running and naming the record that ends with it.
pub(crate) fn still_writing(response: Response, record: Option<&str>) -> Response {
    let mut response = with_stated(
        response,
        &dux_core::client::stated::Stated {
            failure: dux_core::client::stated::Failure::StillWriting,
            field: None,
            done: Vec::new(),
            not_tried: Vec::new(),
        },
    );
    if let Some(value) = record.and_then(|id| axum::http::HeaderValue::from_str(id).ok()) {
        response
            .headers_mut()
            .insert(dux_core::client::stated::OPERATION_HEADER, value);
    }
    response
}

/// Poll until a session id not in `pre` appears, `watch_op` fails, or the timeout
/// elapses: the fallback for the from-PR create. It can race another concurrent create.
pub(crate) async fn await_new_session(
    engine: &EngineHandle,
    pre: &std::collections::HashSet<String>,
    watch_op: Option<&str>,
    timeout: Duration,
) -> AwaitedCreate {
    let deadline = Instant::now() + timeout;
    loop {
        if let Ok(spine) = engine.spine().await
            && let Some(found) = spine.sessions.iter().find(|s| !pre.contains(&s.id))
        {
            return AwaitedCreate::Resolved(found.id.clone());
        }
        if let Some(message) = failed_op_message(engine, watch_op) {
            return AwaitedCreate::Failed(message);
        }
        if Instant::now() >= deadline {
            return AwaitedCreate::Pending;
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
}

/// Like [`await_new_session`] but for projects: a direct add resolves synchronously,
/// and the worker-backed adds are covered by the poll and `watch_op`.
pub(crate) async fn await_new_project(
    engine: &EngineHandle,
    pre: &std::collections::HashSet<String>,
    watch_op: Option<&str>,
    timeout: Duration,
) -> AwaitedCreate {
    let deadline = Instant::now() + timeout;
    loop {
        if let Ok(spine) = engine.spine().await
            && let Some(found) = spine.projects.iter().find(|p| !pre.contains(&p.id))
        {
            return AwaitedCreate::Resolved(found.id.clone());
        }
        if let Some(message) = failed_op_message(engine, watch_op) {
            return AwaitedCreate::Failed(message);
        }
        if Instant::now() >= deadline {
            return AwaitedCreate::Pending;
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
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

/// Records `Idempotency-Key -> created resource id` for a TTL, so a retried create
/// returns the same resource; expired entries are pruned lazily on read.
#[derive(Default)]
pub(crate) struct IdempotencyCache {
    entries: Mutex<HashMap<String, (String, Instant)>>,
}

impl IdempotencyCache {
    pub(crate) fn new() -> Self {
        Self::default()
    }

    /// The recorded resource id for `key` while within the TTL; prunes expired
    /// entries under the lock so one-shot keys cannot grow the map.
    pub(crate) fn get(&self, key: &str) -> Option<String> {
        let now = Instant::now();
        let mut map = self
            .entries
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        map.retain(|_, (_, at)| now.saturating_duration_since(*at) < IDEMPOTENCY_TTL);
        map.get(key).map(|(id, _)| id.clone())
    }

    /// Record `key -> id` (stamped now). A second create with the same key within
    /// the TTL replays this id.
    pub(crate) fn record(&self, key: String, id: String) {
        self.entries
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .insert(key, (id, Instant::now()));
    }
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

    /// Dispatch a project add whose worker refuses, and hand back the engine and
    /// the key its error final landed under.
    ///
    /// The refusal is `create_initial_commit`'s staged-changes stop, which needs
    /// no permission games and so behaves the same under root. The wait for the
    /// final to reach the snapshot is what makes the assertions below about a
    /// present final rather than an absent one.
    async fn engine_with_a_failed_add() -> (dux_core::test_scratch::ScratchDir, EngineHandle, String)
    {
        let tmp = dux_core::test_scratch::ScratchDir::new();
        let engine = crate::test_support::test_engine_handle(tmp.path());

        let repo = tmp.path().join("staged-repo");
        std::fs::create_dir_all(&repo).unwrap();
        let run = |args: &[&str]| {
            let out = dux_core::test_git::fixture_git()
                .args(args)
                .current_dir(&repo)
                .output()
                .unwrap();
            assert!(out.status.success(), "git {args:?} failed");
        };
        run(&["init", "-q", "-b", "main"]);
        std::fs::write(repo.join("staged.txt"), "x").unwrap();
        run(&["add", "staged.txt"]);

        let outcome = engine
            .apply_wire_scoped(
                dux_core::wire::WireCommand::AddProjectCreateInitialCommit {
                    path: repo.to_string_lossy().into_owned(),
                    name: String::new(),
                    checked: None,
                },
                StatusScope::All,
            )
            .await
            .expect("the add dispatches; the worker is what refuses");
        let key = outcome
            .status
            .and_then(|s| s.key)
            .expect("a worker-backed add mints a keyed op");

        let deadline = Instant::now() + Duration::from_secs(10);
        while failed_op_message(&engine, Some(&key)).is_none() {
            assert!(
                Instant::now() < deadline,
                "the add's error final never landed"
            );
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        (tmp, engine, key)
    }

    #[tokio::test]
    async fn await_new_project_fails_on_its_own_ops_error_final() {
        let (_tmp, engine, key) = engine_with_a_failed_add().await;
        let pre = std::collections::HashSet::new();

        let waited = await_new_project(&engine, &pre, Some(&key), Duration::from_secs(5)).await;

        match waited {
            AwaitedCreate::Failed(message) => assert!(
                message.contains("staged changes"),
                "the failure must carry the worker's own words, got {message:?}"
            ),
            _ => panic!("an error final under the watched key must end the wait"),
        }
    }

    /// The discriminating half: the same engine, the same error final in the
    /// snapshot, watched under a key that is not it. Nothing about somebody
    /// else's failure may end this wait, so the route answers 202.
    #[tokio::test]
    async fn await_new_project_ignores_an_error_final_under_another_key() {
        let (_tmp, engine, key) = engine_with_a_failed_add().await;
        let pre = std::collections::HashSet::new();

        let waited = await_new_project(
            &engine,
            &pre,
            Some(&format!("{key}-not-this-one")),
            Duration::from_millis(300),
        )
        .await;

        assert!(
            matches!(waited, AwaitedCreate::Pending),
            "another operation's failure is not this create's answer"
        );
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
        let cache = IdempotencyCache::new();
        assert_eq!(cache.get("k"), None);
        cache.record("k".to_string(), "s_1".to_string());
        assert_eq!(cache.get("k"), Some("s_1".to_string()));
        assert_eq!(cache.get("other"), None);
    }
}
