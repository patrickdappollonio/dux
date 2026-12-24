//! REST verbs for agent tabs. Live tab byte I/O rides the nested PTY socket
//! `/ws/sessions/:id/tabs/:tab/pty` (see `server.rs`); these routes manage only
//! tab lifecycle and provider.
//!
//! Every tab of `:id` is addressable at `.../tabs/:tab`, the session-slot tab
//! included. Closing the slot tab promotes the leftmost other tab into it, a
//! pointer move that leaves the successor's own id, row, process and sockets
//! alone; closing an agent's only tab is refused, because that gesture is the
//! agent's detach.
//!
//! A change that started work still running when it answers (a close, start,
//! stop or move of the first tab) answers `202` with its operation record; a
//! tab create answers `201` naming in `x-dux-operation` the record its start
//! continues under.
//!
//! `stop` ends one tab's process and keeps the tab; `make-first` moves the
//! pointer; `start` is the only start that gets past a recorded launch failure;
//! and `PUT .../focused-tab` normalizes an id that is not a live extra tab to
//! "no memory" rather than rejecting it.

use axum::{
    Json, Router,
    extract::State,
    http::{HeaderMap, StatusCode, header},
    response::{IntoResponse, Response},
    routing::{delete, patch, post, put},
};
use serde::{Deserialize, Serialize};

use dux_core::operations::OperationKind;
use dux_core::wire::WireCommand;

use crate::engine_actor::OperationTicket;
use crate::git_routes::resolve_worktree;
use crate::rest_common::{
    DuxJson, DuxPath as Path, DuxQuery, ForceConnectedQuery, ForceStopQuery, OperationQuery,
    dispatch_guarded, id_within_bound, recorded_answer, recorded_answer_carrying, refusal,
    scope_from_headers, settled_or_accepted, ticket_accepted, unknown_session, unrecorded_answer,
};
use crate::server::AppState;
use std::sync::Arc;

pub(crate) fn routes() -> Router<AppState> {
    Router::new()
        .route("/api/v1/sessions/{id}/tabs", post(create_tab))
        .route("/api/v1/sessions/{id}/tabs/reorder", post(reorder_tabs))
        .route("/api/v1/sessions/{id}/tabs/{tab}", delete(delete_tab))
        .route("/api/v1/sessions/{id}/tabs/{tab}", patch(retarget_tab))
        .route("/api/v1/sessions/{id}/tabs/{tab}/start", post(start_tab))
        .route("/api/v1/sessions/{id}/tabs/{tab}/stop", post(stop_tab))
        .route(
            "/api/v1/sessions/{id}/tabs/{tab}/new-conversation",
            post(new_conversation),
        )
        .route(
            "/api/v1/sessions/{id}/tabs/{tab}/make-first",
            post(make_tab_first),
        )
        .route(
            "/api/v1/sessions/{id}/focused-tab",
            put(set_focused_tab_route),
        )
}

#[derive(Deserialize, Default)]
struct CreateTabBody {
    #[serde(default)]
    provider: Option<String>,
}

/// 201 body for a tab create: the new tab id (used to open the nested PTY socket)
/// plus the effective provider it launched with.
#[derive(Serialize)]
struct CreatedTab {
    tab_id: String,
    provider: String,
}

/// What a tab close did at once: whether it detached the agent, plus the tab that
/// took the session slot when the closed tab was the one holding it. It is the
/// whole 200 body, and rides beside the record in a 202 while the closed tab's
/// program shuts down.
#[derive(Serialize)]
struct ClosedTab {
    detached: bool,
    /// The tab promoted into the session slot, when the closed tab held it.
    #[serde(skip_serializing_if = "Option::is_none")]
    promoted: Option<String>,
}

#[derive(Deserialize)]
struct RetargetBody {
    provider: String,
}

#[derive(Deserialize)]
struct SetFocusedTabBody {
    tab_id: Option<String>,
}

/// `POST /api/v1/sessions/:id/tabs` - create an extra tab; the id is minted
/// synchronously and the launch runs async.
async fn create_tab(
    State(state): State<AppState>,
    Path(id): Path<String>,
    DuxQuery(operation): DuxQuery<OperationQuery>,
    body: Option<DuxJson<CreateTabBody>>,
) -> Response {
    if !id_within_bound(&id) {
        return unknown_session();
    }
    if let Err(resp) = resolve_worktree(&state, id.clone()).await {
        return resp.into_response();
    }
    let provider = body.and_then(|DuxJson(body)| body.provider);
    // Recorded whether or not the client follows it: the answer is the record
    // when it asked, and otherwise names the record its start continues under.
    let ticket = OperationTicket::new(OperationKind::TabCreate);
    let record = Arc::clone(&ticket.record);
    let ticket = Some(ticket);
    match state
        .engine
        .create_agent_tab(id.clone(), provider, ticket)
        .await
    {
        Ok(_) if operation.asked() => ticket_accepted(&record),
        Ok((tab_id, provider)) => {
            let location = format!("/api/v1/sessions/{id}/tabs/{tab_id}");
            let mut response = (
                StatusCode::CREATED,
                [(header::LOCATION, location)],
                Json(CreatedTab { tab_id, provider }),
            )
                .into_response();
            if let Some(value) = record
                .get()
                .and_then(|record| header::HeaderValue::from_str(&record.id).ok())
            {
                response.headers_mut().insert(
                    header::HeaderName::from_static(dux_core::client::stated::OPERATION_HEADER),
                    value,
                );
            }
            response
        }
        Err(e) => refusal(e),
    }
}

/// Body for a tab reorder: every tab of the agent, in the desired order.
#[derive(Deserialize)]
struct ReorderTabsBody {
    tab_ids: Vec<String>,
    /// The strip the caller read; when present, a changed strip answers 409.
    #[serde(default)]
    expected_tab_ids: Option<Vec<String>>,
}

/// 200 body for a tab reorder: the lowest workspace revision certain to show the
/// new order, because a pushed document made before the reorder can still arrive
/// after this answer.
#[derive(Serialize)]
struct ReorderedTabs {
    min_workspace_rev: u64,
}

/// `POST /api/v1/sessions/:id/tabs/reorder` - persist a new tab order; `tab_ids`
/// must be every tab, and the slot holder does not change. The revision is read
/// after the engine applies it; the cached document trails by up to one check.
async fn reorder_tabs(
    State(state): State<AppState>,
    Path(id): Path<String>,
    DuxQuery(operation): DuxQuery<OperationQuery>,
    headers: HeaderMap,
    DuxJson(body): DuxJson<ReorderTabsBody>,
) -> Response {
    if !id_within_bound(&id) {
        return unknown_session();
    }
    if let Err(resp) = resolve_worktree(&state, id.clone()).await {
        return resp.into_response();
    }
    let command = WireCommand::ReorderAgentTabs {
        session_id: id,
        tab_ids: body.tab_ids,
        expected_tab_ids: body.expected_tab_ids,
    };
    let scope = scope_from_headers(&headers, &state.connections);
    if operation.asked() {
        return recorded_answer(
            &state,
            state
                .engine
                .apply_wire_asked(command, scope, OperationKind::TabMove)
                .await,
            &operation,
            |_| StatusCode::OK.into_response(),
        );
    }
    unrecorded_answer(state.engine.apply_wire_scoped(command, scope).await, |_| {
        let published = state
            .engine
            .workspace_docs()
            .borrow()
            .as_ref()
            .map_or(0, |doc| doc.rev);
        Json(ReorderedTabs {
            min_workspace_rev: published.saturating_add(1),
        })
        .into_response()
    })
}

/// Resolve a `.../tabs/:tab` address: `:id` must be a live session and `:tab`
/// one of its tabs, with a bad `:id` answering as an unknown session rather than
/// an unknown tab. The refusal is boxed to keep clippy's large-error lint quiet.
async fn resolve_tab_of_session(
    state: &AppState,
    id: &str,
    tab: &str,
) -> Result<(), Box<Response>> {
    resolve_tab(state, id, tab, ClosingTabs::Unknown).await
}

/// Whether a tab of the session a person closed, whose program has not exited
/// yet, is found: only a close finds it.
#[derive(Clone, Copy, PartialEq, Eq)]
enum ClosingTabs {
    Found,
    Unknown,
}

/// [`resolve_tab_of_session`], finding the session's closing tabs as `closing` says.
async fn resolve_tab(
    state: &AppState,
    id: &str,
    tab: &str,
    closing: ClosingTabs,
) -> Result<(), Box<Response>> {
    if !id_within_bound(id) {
        return Err(Box::new(unknown_session()));
    }
    if !id_within_bound(tab) {
        return Err(Box::new(unknown_tab()));
    }
    if let Err(resp) = resolve_worktree(state, id.to_string()).await {
        return Err(Box::new(resp.into_response()));
    }
    match state.engine.is_slot_tab(id.to_string(), tab).await {
        Ok(true) => {}
        Ok(false) => match state.engine.tab_session(tab.to_string()).await {
            Ok(Some(owner)) if owner == id => {}
            Ok(_) if closing == ClosingTabs::Found => {
                return closing_tab_of_session(state, id, tab).await;
            }
            Ok(_) => return Err(Box::new(unknown_tab())),
            Err(unanswered) => return Err(Box::new(unanswered.into_response())),
        },
        Err(unanswered) => return Err(Box::new(unanswered.into_response())),
    }
    Ok(())
}

/// Nothing when `tab` is a tab of session `id` a person closed whose program
/// has not exited yet; else the 404 for an unknown tab.
async fn closing_tab_of_session(
    state: &AppState,
    id: &str,
    tab: &str,
) -> Result<(), Box<Response>> {
    match state.engine.closing_state(tab.to_string()).await {
        Ok(Some(dux_core::engine::ClosingShell::Tab(closing))) if closing.session_id == id => {
            Ok(())
        }
        Ok(
            Some(
                dux_core::engine::ClosingShell::Tab(_)
                | dux_core::engine::ClosingShell::Terminal(_),
            )
            | None,
        ) => Err(Box::new(unknown_tab())),
        Err(unanswered) => Err(Box::new(unanswered.into_response())),
    }
}

/// `DELETE /api/v1/sessions/:id/tabs/:tab` - close one tab, promoting the
/// leftmost other tab into the slot when this was the slot tab. A tab already
/// closing is found too: `force_stop=true` force-stops its program, and without
/// it the answer says it is already closing.
async fn delete_tab(
    State(state): State<AppState>,
    Path((id, tab)): Path<(String, String)>,
    DuxQuery(operation): DuxQuery<OperationQuery>,
    DuxQuery(force): DuxQuery<ForceConnectedQuery>,
    DuxQuery(force_stop): DuxQuery<ForceStopQuery>,
    client: crate::server::SocketClient,
    headers: HeaderMap,
) -> Response {
    if let Err(resp) = resolve_tab(&state, &id, &tab, ClosingTabs::Found).await {
        return *resp;
    }
    let command = WireCommand::CloseAgentTab {
        session_id: id.clone(),
        tab_id: tab,
        force: force_stop.asked(),
    };
    let result = match dispatch_guarded(
        &state,
        command,
        &headers,
        OperationKind::TabClose,
        &operation,
        &force,
        &client,
    )
    .await
    {
        Ok(result) => result,
        Err(refused) => return refused.into_response(),
    };
    // The close detaches the agent when this was its last live tab; consume
    // that outcome rather than `has_live_process`, which misses a sibling launch.
    // The tab that took the first place is said even while the closed tab's
    // program shuts down, so the strip shows it at once.
    recorded_answer_carrying(
        &state,
        result.map(|guarded| guarded.outcome),
        &operation,
        |outcome| ClosedTab {
            detached: outcome.detached.unwrap_or(true),
            promoted: outcome.promoted.clone(),
        },
    )
}

/// `POST /api/v1/sessions/:id/tabs/:tab/start` - start a dormant tab; the slot
/// tab is as valid a target as any extra tab.
async fn start_tab(
    State(state): State<AppState>,
    Path((id, tab)): Path<(String, String)>,
    DuxQuery(operation): DuxQuery<OperationQuery>,
) -> Response {
    if let Err(resp) = resolve_tab_of_session(&state, &id, &tab).await {
        return *resp;
    }
    // Recorded whether or not the client follows it, as a tab create is.
    let ticket = OperationTicket::new(OperationKind::TabStart);
    let record = Arc::clone(&ticket.record);
    let ticket = Some(ticket);
    match state.engine.start_agent_tab(tab, ticket).await {
        Ok(()) if operation.asked() => ticket_accepted(&record),
        Ok(()) => settled_or_accepted(record.get(), |_| StatusCode::OK.into_response()),
        Err(e) => refusal(e),
    }
}

/// `POST /api/v1/sessions/:id/tabs/:tab/stop` - end any tab's process and keep it
/// dormant; the agent detaches only when it was the last running tab.
async fn stop_tab(
    State(state): State<AppState>,
    Path((id, tab)): Path<(String, String)>,
    DuxQuery(operation): DuxQuery<OperationQuery>,
    DuxQuery(force): DuxQuery<ForceConnectedQuery>,
    client: crate::server::SocketClient,
    headers: HeaderMap,
) -> Response {
    if let Err(resp) = resolve_tab_of_session(&state, &id, &tab).await {
        return *resp;
    }
    let command = WireCommand::StopAgentTab {
        session_id: id,
        tab_id: tab,
    };
    let result = match dispatch_guarded(
        &state,
        command,
        &headers,
        OperationKind::TabStop,
        &operation,
        &force,
        &client,
    )
    .await
    {
        Ok(result) => result,
        Err(refused) => return refused.into_response(),
    };
    recorded_answer(
        &state,
        result.map(|guarded| guarded.outcome),
        &operation,
        |_| StatusCode::OK.into_response(),
    )
}

/// `POST /api/v1/sessions/:id/tabs/:tab/new-conversation` - clear a stopped tab's
/// conversation and start a new one in it.
async fn new_conversation(
    State(state): State<AppState>,
    Path((id, tab)): Path<(String, String)>,
    DuxQuery(operation): DuxQuery<OperationQuery>,
    DuxQuery(force): DuxQuery<ForceConnectedQuery>,
    client: crate::server::SocketClient,
    headers: HeaderMap,
) -> Response {
    if let Err(resp) = resolve_tab_of_session(&state, &id, &tab).await {
        return *resp;
    }
    let command = WireCommand::StartNewConversation {
        session_id: id,
        tab_id: tab,
        pty_size: (24, 80),
    };
    let result = match dispatch_guarded(
        &state,
        command,
        &headers,
        OperationKind::TabNewConversation,
        &operation,
        &force,
        &client,
    )
    .await
    {
        Ok(result) => result,
        Err(refused) => return refused.into_response(),
    };
    recorded_answer(
        &state,
        result.map(|guarded| guarded.outcome),
        &operation,
        |_| StatusCode::OK.into_response(),
    )
}

/// `POST /api/v1/sessions/:id/tabs/:tab/make-first` - make `:tab` the agent's
/// first tab; refused while another device drives the agent unless forced.
async fn make_tab_first(
    State(state): State<AppState>,
    Path((id, tab)): Path<(String, String)>,
    DuxQuery(operation): DuxQuery<OperationQuery>,
    DuxQuery(force): DuxQuery<ForceConnectedQuery>,
    client: crate::server::SocketClient,
    headers: HeaderMap,
) -> Response {
    if let Err(resp) = resolve_tab_of_session(&state, &id, &tab).await {
        return *resp;
    }
    let command = WireCommand::MakeAgentTabFirst {
        session_id: id,
        tab_id: tab,
    };
    let result = match dispatch_guarded(
        &state,
        command,
        &headers,
        OperationKind::TabMakeFirst,
        &operation,
        &force,
        &client,
    )
    .await
    {
        Ok(result) => result,
        Err(refused) => return refused.into_response(),
    };
    recorded_answer(
        &state,
        result.map(|guarded| guarded.outcome),
        &operation,
        |_| StatusCode::OK.into_response(),
    )
}

/// `PATCH /api/v1/sessions/:id/tabs/:tab` - retarget the tab's provider,
/// effective on its next launch; a slot tab delegates to the session-level change.
async fn retarget_tab(
    State(state): State<AppState>,
    Path((id, tab)): Path<(String, String)>,
    headers: HeaderMap,
    DuxJson(body): DuxJson<RetargetBody>,
) -> Response {
    if let Err(resp) = resolve_tab_of_session(&state, &id, &tab).await {
        return *resp;
    }
    let Err(failure) = state
        .engine
        .apply_wire_scoped(
            WireCommand::ChangeAgentTabProvider {
                session_id: id,
                tab_id: tab,
                provider: body.provider,
            },
            scope_from_headers(&headers, &state.connections),
        )
        .await
    else {
        return StatusCode::OK.into_response();
    };
    // A refusal or an invalid value, and an engine that never answered the
    // request it took or never received it, blame the provider; a tab that is
    // not there, something in the way and dux's own failure do not.
    provider_change_answer(failure)
}

/// The answer to a tab provider change that failed: the provider is named for a
/// refusal or an invalid value, and for an engine that never answered the
/// request it took or never received it at all.
fn provider_change_answer(failure: crate::engine_actor::WireFailure) -> Response {
    let blames_provider = matches!(
        failure.reason(),
        dux_core::answer::Reason::Refused
            | dux_core::answer::Reason::Invalid
            | dux_core::answer::Reason::NoAnswer
            | dux_core::answer::Reason::NotSent
    );
    let answer = crate::answer::Answer::from(failure);
    if blames_provider {
        answer.field("provider").into_response()
    } else {
        answer.into_response()
    }
}

/// `PUT /api/v1/sessions/:id/focused-tab`: remember the tab the user last focused
/// on this agent; an id that is not a live extra tab means "no memory".
async fn set_focused_tab_route(
    State(state): State<AppState>,
    Path(id): Path<String>,
    headers: HeaderMap,
    DuxJson(body): DuxJson<SetFocusedTabBody>,
) -> Response {
    if !id_within_bound(&id) {
        return unknown_session();
    }
    if let Err(resp) = resolve_worktree(&state, id.clone()).await {
        return resp.into_response();
    }
    unrecorded_answer(
        state
            .engine
            .apply_wire_scoped(
                WireCommand::SetLastFocusedTab {
                    session_id: id,
                    tab_id: body.tab_id,
                },
                scope_from_headers(&headers, &state.connections),
            )
            .await,
        |_| StatusCode::OK.into_response(),
    )
}

fn unknown_tab() -> Response {
    crate::answer::unknown(dux_core::answer::Subject::Tab).into_response()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::engine_actor::{WireError, WireFailure};
    use dux_core::answer::REASON_HEADER;

    fn answer(failure: WireFailure) -> (StatusCode, Option<String>, Option<String>) {
        let response = provider_change_answer(failure);
        let status = response.status();
        let reason = response
            .headers()
            .get(REASON_HEADER)
            .map(|value| value.to_str().unwrap().to_string());
        let field = response
            .headers()
            .get(dux_core::client::stated::FIELD_HEADER)
            .map(|value| value.to_str().unwrap().to_string());
        (status, reason, field)
    }

    /// An engine that never answered the request it took, or never received it,
    /// answers `503` naming the provider the change was about.
    #[tokio::test]
    async fn an_engine_that_did_not_answer_blames_the_provider() {
        for (failure, reason) in [
            (WireFailure::NoAnswer, "no-answer"),
            (WireFailure::NotSent, "not-sent"),
        ] {
            let (status, got, field) = answer(failure);
            assert_eq!(status, StatusCode::SERVICE_UNAVAILABLE);
            assert_eq!(got.as_deref(), Some(reason));
            assert_eq!(field.as_deref(), Some("provider"));
        }
    }

    /// dux's own failure names no field: the request was about the provider, but
    /// the provider is not what failed.
    #[tokio::test]
    async fn dux_own_failure_blames_no_field() {
        let (status, reason, field) = answer(WireFailure::Refused(WireError::failed("disk full")));
        assert_eq!(status, StatusCode::INTERNAL_SERVER_ERROR);
        assert_eq!(reason.as_deref(), Some("failed"));
        assert_eq!(field, None);
    }
}
