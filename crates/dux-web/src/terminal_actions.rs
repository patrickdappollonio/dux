//! REST verbs for companion terminals: create and delete a terminal for
//! either owner. Live terminal byte I/O rides
//! the nested PTY sockets `/ws/sessions/:id/terminals/:tid/pty` and
//! `/ws/projects/:id/terminals/:tid/pty` (see `server.rs`); these routes manage
//! only the terminal's lifecycle.
//!
//! A session terminal nests under its session, a project terminal under its
//! project, and a standalone terminal has no owner to nest under, so it lives at
//! the un-nested `/api/v1/terminals` and takes no path parameter: nothing has to
//! exist first. Each address serves its own kind only, so a `:tid` belonging to a
//! different owner, or to none, is a 404 rather than a way past ownership.
//!
//! Ownership of `:tid` against the path owner is enforced before every delete,
//! because `DeleteTerminal` looks a terminal up by id alone and checks nothing.
//!
//! `POST /api/v1/terminals/reorder` reorders every companion terminal, all three
//! owners, as one flat global list, and its body is the complete set of ids in the
//! desired order. Runtime-only, with no persistence.
//!
//! `POST /api/v1/terminals/place` moves one project or standalone terminal's row
//! in the agents list's manual order: right after the agent it names, or first.
//!
//! A project or standalone terminal is one tab of a terminal row, which has an
//! id of its own (`trow-N`) for its whole life. The rows have un-nested
//! addresses, since a row id names its owner already and no other kind of row
//! answers to it: `POST /api/v1/terminal-rows/:row/terminals` adds a tab,
//! `POST /api/v1/terminal-rows/:row/reorder` puts the tabs in a new order, and
//! `DELETE /api/v1/terminal-rows/:row` closes the row, every tab of it; a row
//! that is not open is a 404 on each. One tab closes at its own terminal
//! address, as any terminal does.

use axum::{
    Json, Router,
    extract::{Path, Query, State},
    http::{HeaderMap, StatusCode, header},
    response::{IntoResponse, Response},
    routing::{delete, post},
};
use serde::{Deserialize, Serialize};

use dux_core::model::{TerminalOwner, TerminalRoute};
use dux_core::operations::{OperationKind, OperationView};
use dux_core::wire::WireCommand;

use crate::engine_actor::OperationTicket;
use crate::git_routes::resolve_worktree;
use crate::rest_common::{
    ForceConnectedQuery, OperationQuery, dispatch_guarded, id_within_bound, operation_accepted,
    refusal, scope_from_headers, ticket_accepted, unknown_session,
};
use crate::server::AppState;
use std::sync::{Arc, OnceLock};

/// The companion-terminal routes. Session terminals nest under
/// `/sessions/:id` and project terminals under `/projects/:id`, so the owner is
/// resolved/validated from the path, exactly like the other resource-nested REST
/// routes.
pub fn routes() -> Router<AppState> {
    Router::new()
        .route("/api/v1/sessions/{id}/terminals", post(create_terminal))
        .route(
            "/api/v1/sessions/{id}/terminals/{tid}",
            delete(delete_terminal),
        )
        .route(
            "/api/v1/projects/{id}/terminals",
            post(create_project_terminal),
        )
        .route(
            "/api/v1/projects/{id}/terminals/{tid}",
            delete(delete_project_terminal),
        )
        // The literal `reorder` segment is registered BEFORE the `{tid}` delete
        // so a router without literal-over-parameter precedence cannot read a
        // reorder or a place as a terminal id.
        .route("/api/v1/terminals/reorder", post(reorder_terminals))
        .route("/api/v1/terminals/place", post(place_terminal_in_list))
        .route("/api/v1/terminals", post(create_standalone_terminal))
        .route(
            "/api/v1/terminals/{tid}",
            delete(delete_standalone_terminal),
        )
        .route(
            "/api/v1/terminal-rows/{row}/terminals",
            post(add_terminal_row_tab),
        )
        .route(
            "/api/v1/terminal-rows/{row}/reorder",
            post(reorder_terminal_row_tabs),
        )
        .route("/api/v1/terminal-rows/{row}", delete(delete_terminal_row))
}

/// 201 body for a terminal create: the new terminal's id (used to open the nested
/// PTY socket) plus its display label, and for a project or standalone terminal
/// the id of the row it is a tab of.
#[derive(Serialize)]
struct CreatedTerminal {
    terminal_id: String,
    label: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    row_id: Option<String>,
}

/// `POST /api/v1/sessions/:id/terminals`: create a companion terminal for a
/// session. Runs through the dedicated engine request; it mints no status, so no
/// `X-Connection-Id` scoping is needed here.
async fn create_terminal(
    State(state): State<AppState>,
    Path(id): Path<String>,
    Query(operation): Query<OperationQuery>,
) -> Response {
    if !id_within_bound(&id) {
        return unknown_session();
    }
    if let Err(resp) = resolve_worktree(&state, id.clone()).await {
        return resp.into_response();
    }
    let (ticket, followed) = terminal_ticket(&operation);
    match state.engine.create_terminal(id.clone(), ticket).await {
        Ok(_) if let Some(record) = &followed => ticket_accepted(record),
        Ok((terminal_id, label)) => {
            let location = format!("/api/v1/sessions/{id}/terminals/{terminal_id}");
            (
                StatusCode::CREATED,
                [(header::LOCATION, location)],
                Json(CreatedTerminal {
                    terminal_id,
                    label,
                    row_id: None,
                }),
            )
                .into_response()
        }
        Err(e) => refusal(e, StatusCode::BAD_REQUEST),
    }
}

/// `POST /api/v1/projects/:id/terminals` creates a project terminal: a plain
/// shell at the project's repo root with no agent attached. Mirrors
/// `create_terminal`, with the project (not a session) resolved from the path.
async fn create_project_terminal(
    State(state): State<AppState>,
    Path(id): Path<String>,
    Query(operation): Query<OperationQuery>,
) -> Response {
    if !id_within_bound(&id) {
        return unknown_project();
    }
    if state.engine.project_path(id.clone()).await.is_none() {
        return unknown_project();
    }
    let (ticket, followed) = terminal_ticket(&operation);
    match state
        .engine
        .create_project_terminal(id.clone(), ticket)
        .await
    {
        Ok(_) if let Some(record) = &followed => ticket_accepted(record),
        Ok((terminal_id, label)) => {
            let location = format!("/api/v1/projects/{id}/terminals/{terminal_id}");
            let row_id = state.engine.terminal_row_of(terminal_id.clone()).await;
            (
                StatusCode::CREATED,
                [(header::LOCATION, location)],
                Json(CreatedTerminal {
                    terminal_id,
                    label,
                    row_id,
                }),
            )
                .into_response()
        }
        Err(e) => refusal(e, StatusCode::BAD_REQUEST),
    }
}

/// `POST /api/v1/terminals` creates a standalone terminal: a plain shell in the
/// user's home directory, owned by nothing. Un-nested and parameterless, because
/// there is no owner to resolve and nothing that has to exist first, which is
/// exactly why the two routes above each begin by resolving theirs and this one
/// does not.
async fn create_standalone_terminal(
    State(state): State<AppState>,
    Query(operation): Query<OperationQuery>,
) -> Response {
    let (ticket, followed) = terminal_ticket(&operation);
    match state.engine.create_standalone_terminal(ticket).await {
        Ok(_) if let Some(record) = &followed => ticket_accepted(record),
        Ok((terminal_id, label)) => {
            let location = format!("/api/v1/terminals/{terminal_id}");
            let row_id = state.engine.terminal_row_of(terminal_id.clone()).await;
            (
                StatusCode::CREATED,
                [(header::LOCATION, location)],
                Json(CreatedTerminal {
                    terminal_id,
                    label,
                    row_id,
                }),
            )
                .into_response()
        }
        Err(e) => refusal(e, StatusCode::BAD_REQUEST),
    }
}

/// `DELETE /api/v1/terminals/:tid` deletes a standalone terminal, enforcing
/// through the same exhaustive `is_at_route` that `:tid` really is standalone: an
/// owned terminal is a 404 here, so the un-nested address cannot be used to
/// sidestep the cross-owner rejections on the nested ones.
async fn delete_standalone_terminal(
    State(state): State<AppState>,
    Path(tid): Path<String>,
    Query(operation): Query<OperationQuery>,
    Query(force): Query<ForceConnectedQuery>,
    client: crate::server::SocketClient,
    headers: HeaderMap,
) -> Response {
    if !id_within_bound(&tid) {
        return unknown_terminal();
    }
    match state.engine.terminal_owner_of(tid.clone()).await {
        Some(owner) if owner.is_at_route(TerminalRoute::Standalone) => {}
        _ => return unknown_terminal(),
    }
    dispatch_delete(&state, tid, &headers, &operation, &force, &client).await
}

/// `DELETE /api/v1/sessions/:id/terminals/:tid`: delete a companion terminal,
/// enforcing that `:tid` is session-owned by `:id` before dispatching the delete.
async fn delete_terminal(
    State(state): State<AppState>,
    Path((id, tid)): Path<(String, String)>,
    Query(operation): Query<OperationQuery>,
    Query(force): Query<ForceConnectedQuery>,
    client: crate::server::SocketClient,
    headers: HeaderMap,
) -> Response {
    if !id_within_bound(&id) || !id_within_bound(&tid) {
        return unknown_terminal();
    }
    if let Err(resp) = resolve_worktree(&state, id.clone()).await {
        return resp.into_response();
    }
    // Route membership is decided by the owner type's exhaustive
    // `is_at_route`: an unknown terminal, one owned by a different session, or a
    // PROJECT terminal (whose id could otherwise collide with a session id) is a
    // 404, never a cross-owner delete.
    match state.engine.terminal_owner_of(tid.clone()).await {
        Some(owner) if owner.is_at_route(TerminalRoute::Session(&id)) => {}
        _ => return unknown_terminal(),
    }
    dispatch_delete(&state, tid, &headers, &operation, &force, &client).await
}

/// `DELETE /api/v1/projects/:id/terminals/:tid` deletes a project terminal,
/// enforcing that `:tid` is project-owned by `:id` before dispatching the delete.
async fn delete_project_terminal(
    State(state): State<AppState>,
    Path((id, tid)): Path<(String, String)>,
    Query(operation): Query<OperationQuery>,
    Query(force): Query<ForceConnectedQuery>,
    client: crate::server::SocketClient,
    headers: HeaderMap,
) -> Response {
    if !id_within_bound(&id) || !id_within_bound(&tid) {
        return unknown_terminal();
    }
    if state.engine.project_path(id.clone()).await.is_none() {
        return unknown_project();
    }
    // Route membership through the same exhaustive `is_at_route`: a session-owned
    // terminal is a 404 on the project route, exactly as a project terminal is on
    // the session route.
    match state.engine.terminal_owner_of(tid.clone()).await {
        Some(owner) if owner.is_at_route(TerminalRoute::Project(&id)) => {}
        _ => return unknown_terminal(),
    }
    dispatch_delete(&state, tid, &headers, &operation, &force, &client).await
}

/// Body for the global terminal reorder: the complete set of terminal ids in the
/// desired order. Mirrors the sessions `reorder-global` shape.
#[derive(Deserialize)]
struct ReorderTerminalsBody {
    terminal_ids: Vec<String>,
}

/// `POST /api/v1/terminals/reorder`. The flat model's drag for terminals: reorder
/// every companion terminal (all three owners) as one global list.
/// `terminal_ids` must be the complete terminal set; the engine validates strictly
/// and stamps each terminal's runtime `sort_order`. Runtime-only, so no persistence.
async fn reorder_terminals(
    State(state): State<AppState>,
    headers: HeaderMap,
    Json(body): Json<ReorderTerminalsBody>,
) -> Response {
    match state
        .engine
        .apply_wire_scoped(
            WireCommand::ReorderTerminals {
                terminal_ids: body.terminal_ids,
            },
            scope_from_headers(&headers, &state.connections),
        )
        .await
    {
        Ok(_) => StatusCode::OK.into_response(),
        Err(e) => (StatusCode::BAD_REQUEST, e).into_response(),
    }
}

/// Body for placing one terminal's row in the agents list: the terminal and the
/// agent it sits right after, absent or null for the top.
#[derive(Deserialize)]
struct PlaceTerminalBody {
    terminal_id: String,
    #[serde(default)]
    after_agent: Option<String>,
}

/// `POST /api/v1/terminals/place`. The agents list's drag for a project or
/// standalone terminal row: the engine refuses an unknown terminal and an
/// agent's own, which is not a list row. Runtime-only, so no persistence.
async fn place_terminal_in_list(
    State(state): State<AppState>,
    headers: HeaderMap,
    Json(body): Json<PlaceTerminalBody>,
) -> Response {
    match state
        .engine
        .apply_wire_scoped(
            WireCommand::PlaceTerminalInList {
                terminal_id: body.terminal_id,
                after_agent: body.after_agent,
            },
            scope_from_headers(&headers, &state.connections),
        )
        .await
    {
        Ok(_) => StatusCode::OK.into_response(),
        Err(e) => (StatusCode::BAD_REQUEST, e).into_response(),
    }
}

/// `POST /api/v1/terminal-rows/:row/terminals` adds a terminal as the last tab
/// of a project or standalone terminal row. It opens where a new row of that
/// kind opens, with the same environment, and answers as a create does, the
/// `Location` being the new terminal's own address.
async fn add_terminal_row_tab(
    State(state): State<AppState>,
    Path(row): Path<String>,
    Query(operation): Query<OperationQuery>,
) -> Response {
    if !id_within_bound(&row) || !state.engine.terminal_row_open(row.clone()).await {
        return unknown_terminal_row();
    }
    let (ticket, followed) = terminal_ticket(&operation);
    match state
        .engine
        .create_terminal_row_tab(row.clone(), ticket)
        .await
    {
        Ok(_) if let Some(record) = &followed => ticket_accepted(record),
        Ok((terminal_id, label)) => {
            let location = match state.engine.terminal_owner_of(terminal_id.clone()).await {
                Some(TerminalOwner::Project(project_id)) => {
                    format!("/api/v1/projects/{project_id}/terminals/{terminal_id}")
                }
                Some(TerminalOwner::Standalone | TerminalOwner::Session(_)) | None => {
                    format!("/api/v1/terminals/{terminal_id}")
                }
            };
            (
                StatusCode::CREATED,
                [(header::LOCATION, location)],
                Json(CreatedTerminal {
                    terminal_id,
                    label,
                    row_id: Some(row),
                }),
            )
                .into_response()
        }
        Err(e) => refusal(e, StatusCode::BAD_REQUEST),
    }
}

/// 200 body for a row reorder: the lowest workspace revision certain to show
/// the new order, read as for an agent's tab reorder. A pushed document made
/// before the reorder can arrive after this answer, so the browser keeps its
/// own order until a document at or past this revision replaces it.
#[derive(Serialize)]
struct ReorderedRowTabs {
    min_workspace_rev: u64,
}

/// `POST /api/v1/terminal-rows/:row/reorder`: put the row's tabs in the order
/// `terminal_ids` gives, which must be every tab of the row. The row keeps its
/// place in the list. Runtime-only, so no persistence.
async fn reorder_terminal_row_tabs(
    State(state): State<AppState>,
    Path(row): Path<String>,
    headers: HeaderMap,
    Json(body): Json<ReorderTerminalsBody>,
) -> Response {
    if !id_within_bound(&row) || !state.engine.terminal_row_open(row.clone()).await {
        return unknown_terminal_row();
    }
    match state
        .engine
        .apply_wire_scoped(
            WireCommand::ReorderTerminalRowTabs {
                row_id: row,
                terminal_ids: body.terminal_ids,
            },
            scope_from_headers(&headers, &state.connections),
        )
        .await
    {
        Ok(_) => {
            // Read once the engine has applied the reorder: the document
            // published by then may or may not show it, and every later one
            // does.
            let published = state
                .engine
                .workspace_docs()
                .borrow()
                .as_ref()
                .map_or(0, |doc| doc.rev);
            Json(ReorderedRowTabs {
                min_workspace_rev: published.saturating_add(1),
            })
            .into_response()
        }
        Err(e) => refusal(e, StatusCode::BAD_REQUEST),
    }
}

/// `DELETE /api/v1/terminal-rows/:row` closes a row of project or standalone
/// terminals, every tab of it: refused over a device driving the row or one
/// that lost its connection while driving it, as closing one of its tabs is.
async fn delete_terminal_row(
    State(state): State<AppState>,
    Path(row): Path<String>,
    Query(operation): Query<OperationQuery>,
    Query(force): Query<ForceConnectedQuery>,
    client: crate::server::SocketClient,
    headers: HeaderMap,
) -> Response {
    if !id_within_bound(&row) || !state.engine.terminal_row_open(row.clone()).await {
        return unknown_terminal_row();
    }
    let command = WireCommand::DeleteTerminalRow { row_id: row };
    dispatch_close(&state, command, &headers, &operation, &force, &client).await
}

/// The shared delete dispatch: `WireCommand::DeleteTerminal` is id-keyed and
/// owner-blind by design; ownership was already enforced by the route above.
async fn dispatch_delete(
    state: &AppState,
    tid: String,
    headers: &HeaderMap,
    operation: &OperationQuery,
    force: &ForceConnectedQuery,
    client: &crate::server::SocketClient,
) -> Response {
    let command = WireCommand::DeleteTerminal { terminal_id: tid };
    dispatch_close(state, command, headers, operation, force, client).await
}

/// Close one terminal or one terminal row through the guarded dispatch:
/// `204 No Content`, or the operation when the client follows it.
async fn dispatch_close(
    state: &AppState,
    command: WireCommand,
    headers: &HeaderMap,
    operation: &OperationQuery,
    force: &ForceConnectedQuery,
    client: &crate::server::SocketClient,
) -> Response {
    let result = match dispatch_guarded(
        state,
        command,
        headers,
        OperationKind::TerminalClose,
        operation,
        force,
        client,
    )
    .await
    {
        Ok(result) => result,
        Err(refused) => return refused.into_response(),
    };
    match result.and_then(|guarded| {
        if operation.asked() {
            guarded.followed().map(|(_, op)| Some(op))
        } else {
            Ok(None)
        }
    }) {
        Ok(Some(op)) => operation_accepted(&op),
        Ok(None) => StatusCode::NO_CONTENT.into_response(),
        Err(e) => refusal(e, StatusCode::BAD_REQUEST),
    }
}

/// A terminal create followed as an operation carries a ticket, and the route
/// keeps the slot the engine leaves its record in, to answer with.
fn terminal_ticket(
    operation: &OperationQuery,
) -> (
    Option<OperationTicket>,
    Option<Arc<OnceLock<OperationView>>>,
) {
    // Recorded whether or not the client follows it; the answer is the record
    // only when it asked.
    let ticket = OperationTicket::new(OperationKind::TerminalCreate);
    let followed = operation.asked().then(|| Arc::clone(&ticket.record));
    (Some(ticket), followed)
}

fn unknown_terminal() -> Response {
    (StatusCode::NOT_FOUND, "unknown terminal").into_response()
}

fn unknown_terminal_row() -> Response {
    (StatusCode::NOT_FOUND, "unknown terminal row").into_response()
}

fn unknown_project() -> Response {
    (StatusCode::NOT_FOUND, "unknown project").into_response()
}
