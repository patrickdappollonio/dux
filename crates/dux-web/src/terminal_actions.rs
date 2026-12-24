//! REST verbs for companion terminals: create and delete a terminal for
//! either owner. Live terminal byte I/O rides the nested PTY sockets
//! `/ws/sessions/:id/terminals/:tid/pty` and
//! `/ws/projects/:id/terminals/:tid/pty` (see `server.rs`); these routes manage
//! only the terminal's lifecycle.
//!
//! A session terminal nests under its session, a project terminal under its
//! project, and a standalone terminal lives un-nested at `/api/v1/terminals`
//! with no path parameter. Each address serves its own kind only, and ownership
//! is enforced before every delete, because `DeleteTerminal` looks a terminal up
//! by id alone and checks nothing.
//!
//! The terminal-row addresses add a tab to a project or standalone row and
//! reorder or close that row; one tab closes at its own terminal address.
//!
//! A close answers `202` with its record while the shell shuts down, and the
//! record ends when it has exited or been force-stopped. A close also finds a
//! terminal a person already closed whose shell has not exited yet: with
//! `force_stop=true` its shell is force-stopped at once, and without it the
//! answer says it is already closing.

use axum::{
    Json, Router,
    extract::State,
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
    DuxJson, DuxPath as Path, DuxQuery, ForceConnectedQuery, ForceStopQuery, OperationQuery,
    dispatch_guarded, id_within_bound, recorded_answer, refusal, scope_from_headers,
    ticket_accepted, unknown_project, unknown_session, unrecorded_answer,
};
use crate::server::AppState;
use std::sync::{Arc, OnceLock};

/// The companion-terminal routes. Session terminals nest under `/sessions/:id`
/// and project terminals under `/projects/:id`, so the owner comes from the path.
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

/// 201 body for a terminal create: the new terminal's id, its display label, and
/// for a project or standalone terminal the id of its row.
#[derive(Serialize)]
struct CreatedTerminal {
    terminal_id: String,
    label: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    row_id: Option<String>,
}

/// `POST /api/v1/sessions/:id/terminals`: create a companion terminal for a
/// session; it mints no status, so no `X-Connection-Id` scoping is needed.
async fn create_terminal(
    State(state): State<AppState>,
    Path(id): Path<String>,
    DuxQuery(operation): DuxQuery<OperationQuery>,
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
        Err(e) => refusal(e),
    }
}

/// `POST /api/v1/projects/:id/terminals` creates a project terminal: a plain
/// shell at the project's repo root with no agent attached.
async fn create_project_terminal(
    State(state): State<AppState>,
    Path(id): Path<String>,
    DuxQuery(operation): DuxQuery<OperationQuery>,
) -> Response {
    if !id_within_bound(&id) {
        return unknown_project();
    }
    match state.engine.project_path(id.clone()).await {
        Ok(Some(_)) => {}
        Ok(None) => return unknown_project(),
        Err(unanswered) => return unanswered.into_response(),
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
            // The terminal is made; a row the engine could not name is left out
            // rather than turning the creation into a failure.
            let row_id = state
                .engine
                .terminal_row_of(terminal_id.clone())
                .await
                .ok()
                .flatten();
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
        Err(e) => refusal(e),
    }
}

/// `POST /api/v1/terminals` creates a standalone terminal: a plain shell in the
/// user's home directory, owned by nothing, so the route is un-nested.
async fn create_standalone_terminal(
    State(state): State<AppState>,
    DuxQuery(operation): DuxQuery<OperationQuery>,
) -> Response {
    let (ticket, followed) = terminal_ticket(&operation);
    match state.engine.create_standalone_terminal(ticket).await {
        Ok(_) if let Some(record) = &followed => ticket_accepted(record),
        Ok((terminal_id, label)) => {
            let location = format!("/api/v1/terminals/{terminal_id}");
            // The terminal is made; a row the engine could not name is left out
            // rather than turning the creation into a failure.
            let row_id = state
                .engine
                .terminal_row_of(terminal_id.clone())
                .await
                .ok()
                .flatten();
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
        Err(e) => refusal(e),
    }
}

/// `DELETE /api/v1/terminals/:tid` deletes a standalone terminal, enforcing
/// through `is_at_route` that it really is standalone; an owned one is a 404.
async fn delete_standalone_terminal(
    State(state): State<AppState>,
    Path(tid): Path<String>,
    DuxQuery(operation): DuxQuery<OperationQuery>,
    DuxQuery(force): DuxQuery<ForceConnectedQuery>,
    DuxQuery(force_stop): DuxQuery<ForceStopQuery>,
    client: crate::server::SocketClient,
    headers: HeaderMap,
) -> Response {
    if !id_within_bound(&tid) {
        return unknown_terminal();
    }
    if let Err(response) = closable_terminal_at(&state, &tid, TerminalRoute::Standalone).await {
        return *response;
    }
    dispatch_delete(
        &state,
        tid,
        &headers,
        &operation,
        &force,
        &force_stop,
        &client,
    )
    .await
}

/// Nothing when terminal `tid` is open, or closing after a person closed it,
/// and is owned at `route`; else the 404 for an unknown terminal, or the 503 for
/// an engine that could not say.
async fn closable_terminal_at(
    state: &AppState,
    tid: &str,
    route: TerminalRoute<'_>,
) -> Result<(), Box<Response>> {
    match state.engine.terminal_at_route(tid, route).await {
        Ok(true) => return Ok(()),
        Ok(false) => {}
        Err(unanswered) => return Err(Box::new(unanswered.into_response())),
    }
    match state.engine.closing_state(tid.to_string()).await {
        Ok(Some(dux_core::engine::ClosingShell::Terminal(closing)))
            if closing.owner.is_at_route(route) =>
        {
            Ok(())
        }
        Ok(
            Some(
                dux_core::engine::ClosingShell::Terminal(_)
                | dux_core::engine::ClosingShell::Tab(_),
            )
            | None,
        ) => Err(Box::new(unknown_terminal())),
        Err(unanswered) => Err(Box::new(unanswered.into_response())),
    }
}

/// Nothing when terminal row `row` is open; else the 404 for an unknown row,
/// or the 503 for an engine that could not say.
async fn open_terminal_row(state: &AppState, row: &str) -> Result<(), Box<Response>> {
    if !id_within_bound(row) {
        return Err(Box::new(unknown_terminal_row()));
    }
    match state.engine.terminal_row_open(row.to_string()).await {
        Ok(true) => Ok(()),
        Ok(false) => Err(Box::new(unknown_terminal_row())),
        Err(unanswered) => Err(Box::new(unanswered.into_response())),
    }
}

/// `DELETE /api/v1/sessions/:id/terminals/:tid`: delete a companion terminal,
/// enforcing that `:tid` is session-owned by `:id` before dispatching the delete.
async fn delete_terminal(
    State(state): State<AppState>,
    Path((id, tid)): Path<(String, String)>,
    DuxQuery(operation): DuxQuery<OperationQuery>,
    DuxQuery(force): DuxQuery<ForceConnectedQuery>,
    DuxQuery(force_stop): DuxQuery<ForceStopQuery>,
    client: crate::server::SocketClient,
    headers: HeaderMap,
) -> Response {
    if !id_within_bound(&id) || !id_within_bound(&tid) {
        return unknown_terminal();
    }
    if let Err(resp) = resolve_worktree(&state, id.clone()).await {
        return resp.into_response();
    }
    // Route membership is decided by the owner's exhaustive `is_at_route`: an
    // unknown terminal or another owner's is a 404, never a cross-owner delete.
    if let Err(response) = closable_terminal_at(&state, &tid, TerminalRoute::Session(&id)).await {
        return *response;
    }
    dispatch_delete(
        &state,
        tid,
        &headers,
        &operation,
        &force,
        &force_stop,
        &client,
    )
    .await
}

/// `DELETE /api/v1/projects/:id/terminals/:tid` deletes a project terminal,
/// enforcing that `:tid` is project-owned by `:id` before dispatching the delete.
async fn delete_project_terminal(
    State(state): State<AppState>,
    Path((id, tid)): Path<(String, String)>,
    DuxQuery(operation): DuxQuery<OperationQuery>,
    DuxQuery(force): DuxQuery<ForceConnectedQuery>,
    DuxQuery(force_stop): DuxQuery<ForceStopQuery>,
    client: crate::server::SocketClient,
    headers: HeaderMap,
) -> Response {
    if !id_within_bound(&id) || !id_within_bound(&tid) {
        return unknown_terminal();
    }
    match state.engine.project_path(id.clone()).await {
        Ok(Some(_)) => {}
        Ok(None) => return unknown_project(),
        Err(unanswered) => return unanswered.into_response(),
    }
    // The same exhaustive `is_at_route`: a session-owned terminal is a 404 here.
    if let Err(response) = closable_terminal_at(&state, &tid, TerminalRoute::Project(&id)).await {
        return *response;
    }
    dispatch_delete(
        &state,
        tid,
        &headers,
        &operation,
        &force,
        &force_stop,
        &client,
    )
    .await
}

/// Body for the global terminal reorder: every terminal id, in the desired order.
#[derive(Deserialize)]
struct ReorderTerminalsBody {
    terminal_ids: Vec<String>,
}

/// `POST /api/v1/terminals/reorder` reorders every companion terminal as one
/// global list; `terminal_ids` must be the complete set. Runtime-only.
async fn reorder_terminals(
    State(state): State<AppState>,
    headers: HeaderMap,
    DuxJson(body): DuxJson<ReorderTerminalsBody>,
) -> Response {
    unrecorded_answer(
        state
            .engine
            .apply_wire_scoped(
                WireCommand::ReorderTerminals {
                    terminal_ids: body.terminal_ids,
                },
                scope_from_headers(&headers, &state.connections),
            )
            .await,
        |_| StatusCode::OK.into_response(),
    )
}

/// Body for placing one terminal's row in the agents list: the terminal and the
/// agent it sits right after, absent or null for the top.
#[derive(Deserialize)]
struct PlaceTerminalBody {
    terminal_id: String,
    #[serde(default)]
    after_agent: Option<String>,
}

/// `POST /api/v1/terminals/place` moves a project or standalone terminal's row to
/// just after the agent it names, or first; runtime-only.
async fn place_terminal_in_list(
    State(state): State<AppState>,
    headers: HeaderMap,
    DuxJson(body): DuxJson<PlaceTerminalBody>,
) -> Response {
    unrecorded_answer(
        state
            .engine
            .apply_wire_scoped(
                WireCommand::PlaceTerminalInList {
                    terminal_id: body.terminal_id,
                    after_agent: body.after_agent,
                },
                scope_from_headers(&headers, &state.connections),
            )
            .await,
        |_| StatusCode::OK.into_response(),
    )
}

/// `POST /api/v1/terminal-rows/:row/terminals` adds a terminal as the row's last
/// tab, with the environment a new row of that kind gets.
async fn add_terminal_row_tab(
    State(state): State<AppState>,
    Path(row): Path<String>,
    DuxQuery(operation): DuxQuery<OperationQuery>,
) -> Response {
    if let Err(response) = open_terminal_row(&state, &row).await {
        return *response;
    }
    let (ticket, followed) = terminal_ticket(&operation);
    match state
        .engine
        .create_terminal_row_tab(row.clone(), ticket)
        .await
    {
        Ok(_) if let Some(record) = &followed => ticket_accepted(record),
        Ok((terminal_id, label)) => {
            // The terminal is made; an owner the engine could not name gives the
            // standalone address rather than turning the creation into a failure.
            let location = match state.engine.terminal_owner_of(terminal_id.clone()).await {
                Ok(Some(TerminalOwner::Project(project_id))) => {
                    format!("/api/v1/projects/{project_id}/terminals/{terminal_id}")
                }
                Ok(Some(TerminalOwner::Standalone | TerminalOwner::Session(_)) | None) | Err(_) => {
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
        Err(e) => refusal(e),
    }
}

/// 200 body for a row reorder: the lowest workspace revision certain to show the
/// new order, read as for an agent's tab reorder.
#[derive(Serialize)]
struct ReorderedRowTabs {
    min_workspace_rev: u64,
}

/// `POST /api/v1/terminal-rows/:row/reorder` puts the row's tabs in the order
/// `terminal_ids` gives, which must be every tab of the row. Runtime-only.
async fn reorder_terminal_row_tabs(
    State(state): State<AppState>,
    Path(row): Path<String>,
    headers: HeaderMap,
    DuxJson(body): DuxJson<ReorderTerminalsBody>,
) -> Response {
    if let Err(response) = open_terminal_row(&state, &row).await {
        return *response;
    }
    let result = state
        .engine
        .apply_wire_scoped(
            WireCommand::ReorderTerminalRowTabs {
                row_id: row,
                terminal_ids: body.terminal_ids,
            },
            scope_from_headers(&headers, &state.connections),
        )
        .await;
    unrecorded_answer(result, |_| {
        // Read after the engine applied the reorder: this document may not
        // show it, and every later one does.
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
    })
}

/// `DELETE /api/v1/terminal-rows/:row` closes a row of project or standalone
/// terminals, every tab of it, refusing over a device that drives it.
async fn delete_terminal_row(
    State(state): State<AppState>,
    Path(row): Path<String>,
    DuxQuery(operation): DuxQuery<OperationQuery>,
    DuxQuery(force): DuxQuery<ForceConnectedQuery>,
    DuxQuery(force_stop): DuxQuery<ForceStopQuery>,
    client: crate::server::SocketClient,
    headers: HeaderMap,
) -> Response {
    if let Err(response) = open_terminal_row(&state, &row).await {
        return *response;
    }
    let command = WireCommand::DeleteTerminalRow {
        row_id: row,
        force: force_stop.asked(),
    };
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
    force_stop: &ForceStopQuery,
    client: &crate::server::SocketClient,
) -> Response {
    let command = WireCommand::DeleteTerminal {
        terminal_id: tid,
        force: force_stop.asked(),
    };
    dispatch_close(state, command, headers, operation, force, client).await
}

/// Close one terminal or one terminal row through the guarded dispatch:
/// `204 No Content` when the close ended at dispatch, else `202` with the
/// record that follows it, and the record whenever the client follows it.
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
    recorded_answer(
        state,
        result.map(|guarded| guarded.outcome),
        operation,
        |_| StatusCode::NO_CONTENT.into_response(),
    )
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
    crate::answer::unknown(dux_core::answer::Subject::Terminal).into_response()
}

fn unknown_terminal_row() -> Response {
    crate::answer::unknown(dux_core::answer::Subject::TerminalRow).into_response()
}
