//! REST write verbs for sessions/agents.
//!
//! Each handler reads the optional `X-Connection-Id` header into a per-connection
//! [`StatusScope`], so an operation's toasts reach only the originating client,
//! then dispatches the matching [`WireCommand`] through
//! [`EngineHandle::apply_wire_scoped`]. The id is the one `/ws/events` hands the
//! client in its `connected` frame.
//!
//! The create route honors `Idempotency-Key`, followed (`?operation=1`) or not,
//! and discriminates its body on `new`, `fork`, `from_worktree` or `from_pr`.
//! Delete takes `?delete_worktree=` and either a JSON body carrying both
//! delete-dialog boxes' answers or the older `?delete_branch=`; with neither,
//! only the branch dux can prove it made goes. `POST /api/v1/pull-requests/resolve`
//! is a read among these writes: it starts nothing and answers directly.
//!
//! The idempotent `200` replay serves [`crate::workspace_routes::SessionWithTerminals`],
//! the same shape as `GET /api/v1/sessions/:id`; the create's `201` does so only
//! when the view is available and otherwise answers a minimal id-only body.
//!
//! A create never waits for its worker: it answers `201` when its record ended
//! succeeded at dispatch and `202` with that record otherwise, which ends naming
//! the agent it made or saying why it failed. A refusal answers its reason. An
//! `Idempotency-Key` maps to the record while the create runs, so a retry under
//! the same key answers that record, and to the agent once one is made at dispatch.

use axum::{
    Json, Router,
    extract::State,
    http::{HeaderMap, StatusCode, header},
    response::{IntoResponse, Response},
    routing::{patch, post, put},
};
use serde::{Deserialize, Serialize};

use dux_core::answer::Reason;
use dux_core::operations::{OperationKind, OperationState};
use dux_core::prose::Prose;
use dux_core::wire::WireCommand;

use crate::answer::{self, Answer};

use crate::git_routes::resolve_worktree;
use crate::rest_common::{
    DuxJson, DuxPath as Path, DuxQuery, ForceConnectedQuery, OperationQuery, delete_answer,
    dispatch_guarded, id_within_bound, idempotency_key, operation_accepted, outcome_is_error,
    recorded_answer, refusal, require_configured_provider, scope_from_headers, unknown_session,
    unrecorded_answer,
};
use crate::server::AppState;

/// The session-action routes. The per-session `GET` lives in `workspace_routes`,
/// and axum merges the per-path method routers, so the verbs coexist.
pub fn routes() -> Router<AppState> {
    Router::new()
        .route("/api/v1/sessions", post(create_session))
        .route(
            "/api/v1/pull-requests/resolve",
            post(resolve_pull_request_reference),
        )
        .route(
            "/api/v1/pull-requests/clone-destination",
            post(check_pull_request_clone_destination),
        )
        .route("/api/v1/sessions/reorder-global", post(reorder_agents))
        .route("/api/v1/sidebar/order", post(apply_sidebar_order))
        .route(
            "/api/v1/sessions/{id}",
            patch(patch_session).delete(delete_session),
        )
        .route(
            "/api/v1/sessions/{id}/branch-unpushed",
            axum::routing::get(session_branch_unpushed),
        )
        .route(
            "/api/v1/sessions/{id}/uncommitted-files",
            axum::routing::get(session_uncommitted_files),
        )
        .route(
            "/api/v1/sessions/{id}/branch-pushed",
            axum::routing::get(session_branch_pushed),
        )
        .route(
            "/api/v1/sessions/{id}/folder-files",
            axum::routing::get(session_folder_files),
        )
        .route(
            "/api/v1/standalone-agents/new-folder",
            axum::routing::get(standalone_new_folder),
        )
        .route("/api/v1/sessions/{id}/reconnect", post(reconnect_session))
        .route(
            "/api/v1/sessions/{id}/rerun-startup-command",
            post(rerun_startup_command),
        )
        .route("/api/v1/sessions/{id}/kill", post(kill_session))
        .route(
            "/api/v1/sessions/{id}/recreate-working-copy",
            post(recreate_working_copy),
        )
        .route(
            "/api/v1/sessions/{id}/working-copy",
            axum::routing::get(session_working_copy),
        )
        .route(
            "/api/v1/sessions/{id}/pull-requests",
            post(attach_pull_request),
        )
        .route(
            "/api/v1/sessions/{id}/pull-requests/detach",
            post(detach_pull_request),
        )
        .route(
            "/api/v1/sessions/{id}/pull-requests/hide",
            post(hide_pull_request),
        )
        .route(
            "/api/v1/sessions/{id}/pull-requests/show",
            post(show_pull_request),
        )
        .route(
            "/api/v1/sessions/{id}/pull-requests/sort",
            put(set_pull_request_sort),
        )
        .route(
            "/api/v1/sessions/{id}/pull-requests/move",
            post(move_pull_request),
        )
        .route(
            "/api/v1/sessions/{id}/pull-requests/order",
            put(reorder_pull_requests),
        )
        .route(
            "/api/v1/sessions/{id}/pull-requests/branches",
            axum::routing::get(pull_request_branches),
        )
        .route(
            "/api/v1/sessions/{id}/pull-requests/refresh",
            post(refresh_pull_requests),
        )
}

// ── Create ───────────────────────────────────────────────────────────────────

/// Discriminated create request; `kind` selects the variant, each mapping onto an
/// existing create [`WireCommand`]. `name` is optional everywhere.
#[derive(Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
enum CreateSessionBody {
    New {
        project_id: String,
        #[serde(default)]
        name: String,
        #[serde(default)]
        copy_uncommitted_changes: Option<bool>,
        /// The client's confirmation that attaching to an existing branch of the
        /// same name is intended; absent or false makes the server refuse (409).
        #[serde(default)]
        use_existing_branch: bool,
    },
    Fork {
        session_id: String,
        #[serde(default)]
        name: String,
    },
    FromWorktree {
        project_id: String,
        worktree_path: String,
        #[serde(default)]
        name: String,
    },
    FromPr {
        project_id: String,
        pr: String,
        #[serde(default)]
        name: String,
        /// The client's agreement to a review copy of the pull request, for a
        /// branch that cannot be used as it is; absent or false refuses and asks.
        #[serde(default)]
        review_copy: bool,
        /// The identifier of the warning the agreement answers, as the refusal carried it.
        #[serde(default)]
        review_copy_warned: Option<String>,
        /// The client agrees with a flag rather than a box (the command line).
        #[serde(default)]
        review_copy_by_flag: bool,
        /// An id the client gives this create, echoed on the question a refusal puts.
        #[serde(default)]
        ask_id: Option<String>,
    },
    /// A STANDALONE agent: run a provider in a folder the user already has. It
    /// carries no `project_id` and is the only kind carrying a `provider`.
    Standalone {
        /// An absolute path on the SERVER's filesystem; it does not have to be a repository.
        folder: String,
        #[serde(default)]
        name: String,
        #[serde(default)]
        provider: Option<String>,
    },
    /// A STANDALONE agent in a new folder dux creates for it, named after the
    /// agent, in the standalone agents folder. The name is required.
    StandaloneNewFolder {
        name: String,
        #[serde(default)]
        provider: Option<String>,
    },
}

impl CreateSessionBody {
    fn into_wire(self) -> WireCommand {
        match self {
            CreateSessionBody::New {
                project_id,
                name,
                copy_uncommitted_changes,
                use_existing_branch,
            } => WireCommand::CreateAgent {
                project_id,
                name,
                use_existing_branch,
                copy_uncommitted_changes,
                name_checked: None,
            },
            CreateSessionBody::Fork { session_id, name } => {
                WireCommand::ForkSession { session_id, name }
            }
            CreateSessionBody::FromWorktree {
                project_id,
                worktree_path,
                name,
            } => WireCommand::CreateAgentFromWorktree {
                project_id,
                worktree_path,
                name,
                checked: None,
            },
            CreateSessionBody::FromPr {
                project_id,
                pr,
                name,
                review_copy,
                review_copy_warned,
                review_copy_by_flag,
                ask_id,
            } => WireCommand::CreateAgentFromPr {
                project_id,
                pr,
                name,
                review_copy,
                review_copy_warned,
                review_copy_by_flag,
                ask_id,
            },
            CreateSessionBody::Standalone {
                folder,
                name,
                provider,
            } => WireCommand::CreateStandaloneAgent {
                folder,
                name,
                provider,
            },
            CreateSessionBody::StandaloneNewFolder { name, provider } => {
                WireCommand::CreateStandaloneAgentInNewFolder { name, provider }
            }
        }
    }
}

/// The answer to a create sent again under the key that `previous` was
/// recorded under, or `None` when what it points at is gone.
async fn replay_created_session(
    state: &AppState,
    previous: crate::rest_common::Remembered,
    operation: &OperationQuery,
) -> Option<Response> {
    let made = match previous {
        crate::rest_common::Remembered::Made(id) => id,
        // A create not made at dispatch keeps its key under its record, kept
        // for as long as the key: a retry answers that record while it runs or
        // when the client follows it, and, unfollowed, the agent it made once
        // it succeeded.
        crate::rest_common::Remembered::Record(previous) => {
            let record = state
                .engine
                .operations()
                .view(&previous, std::time::Instant::now())?;
            let made = record
                .created
                .first()
                .filter(|_| !operation.asked() && record.state == OperationState::Succeeded)
                .cloned();
            let Some(created) = made else {
                return Some(operation_accepted(&record));
            };
            created
        }
    };
    let read = match state.engine.session(made).await {
        Ok(found) => found?,
        Err(unanswered) => return Some(unanswered.into_response()),
    };
    let (session, terminals) = (read.session, read.terminals);
    Some(
        (
            StatusCode::OK,
            Json(crate::workspace_routes::SessionWithTerminals::new(
                session, terminals,
            )),
        )
            .into_response(),
    )
}

/// Turn the create's body into its wire command, running the git checks on the
/// blocking pool. An unconfirmed user-typed name that names an existing branch is
/// refused with a confirmable 409 rather than silently adopting its history; an
/// adopt's worktree listing is read here too.
async fn checked_create_command(
    state: &AppState,
    body: CreateSessionBody,
) -> Result<WireCommand, crate::rest_common::RouteRejection> {
    match body.into_wire() {
        WireCommand::CreateAgent {
            project_id,
            name,
            copy_uncommitted_changes,
            use_existing_branch,
            ..
        } => {
            let trimmed = name.trim().to_string();
            let mut name_checked = None;
            if !use_existing_branch && !trimmed.is_empty() {
                match state
                    .engine
                    .create_agent_branch_plan(project_id.clone(), trimmed.clone())
                    .await
                {
                    Ok(Some(dux_core::git::CreateAgentBranchPlan::ExistingBranch { location })) => {
                        let location = match location {
                            dux_core::git::BranchLocation::Local => "local",
                            dux_core::git::BranchLocation::Remote => "remote",
                        };
                        let sentence = dux_core::prose::Prose::new()
                            .text("A branch named ")
                            .name(trimmed.clone())
                            .text(format!(
                                " already exists ({location}), so dux did not create the agent. \
                                 Create it on that branch, or choose another name."
                            ));
                        return Err(crate::answer::Answer::prose(
                            dux_core::answer::Reason::ExistingBranch,
                            sentence,
                        )
                        .data(
                            "existing_branch",
                            serde_json::json!({ "name": trimmed, "location": location }),
                        )
                        .into_response()
                        .into());
                    }
                    Ok(Some(_)) => name_checked = Some(trimmed),
                    Ok(None) => {}
                    Err(unanswered) => return Err(unanswered.into_response().into()),
                }
            }
            Ok(WireCommand::CreateAgent {
                project_id,
                name,
                copy_uncommitted_changes,
                use_existing_branch,
                name_checked,
            })
        }
        WireCommand::CreateAgentFromWorktree {
            project_id,
            worktree_path,
            name,
            ..
        } => checked_adopt_command(state, project_id, worktree_path, name).await,
        other => Ok(other),
    }
}

/// [`checked_create_command`] for an adopt: refused first when a change is
/// in the way of it, then the project's worktrees listed on the blocking pool.
async fn checked_adopt_command(
    state: &AppState,
    project_id: String,
    worktree_path: String,
    name: String,
) -> Result<WireCommand, crate::rest_common::RouteRejection> {
    // A change in the way (the project being removed) is refused first, as the
    // engine refuses it, and before git runs against a project that is going.
    let unchecked = WireCommand::CreateAgentFromWorktree {
        project_id: project_id.clone(),
        worktree_path: worktree_path.clone(),
        name: name.clone(),
        checked: None,
    };
    match state.engine.wire_admission_refusal(unchecked).await {
        // The admission refuses only for a change in the way, never for a create.
        Ok(Some(in_the_way)) => {
            let refused = crate::engine_actor::WireError::of(&in_the_way.into());
            return Err(create_refusal(refused.into(), &OperationQuery::default()).into());
        }
        Ok(None) => {}
        Err(unanswered) => return Err(unanswered.into_response().into()),
    }
    let inputs = match state
        .engine
        .project_worktree_inputs(project_id.clone())
        .await
    {
        Ok(Some(inputs)) => inputs,
        Ok(None) => {
            return Ok(WireCommand::CreateAgentFromWorktree {
                project_id,
                worktree_path,
                name,
                checked: None,
            });
        }
        Err(unanswered) => return Err(unanswered.into_response().into()),
    };
    let path = worktree_path.clone();
    let checked = tokio::task::spawn_blocking(move || {
        dux_core::route_checks::check_adopt_worktree(
            &inputs.project,
            &inputs.paths,
            &inputs.sessions,
            &inputs.projects,
            &path,
        )
    })
    .await;
    match checked {
        Ok(Ok(checked)) => Ok(WireCommand::CreateAgentFromWorktree {
            project_id,
            worktree_path,
            name,
            checked: Some(checked),
        }),
        Ok(Err(refused)) => Err(refusal(crate::engine_actor::WireError::of(&refused)).into()),
        Err(e) => Err(
            crate::answer::task_failed("check the worktree to adopt", &e)
                .into_response()
                .into(),
        ),
    }
}

/// Dispatch a create and tell an accepted outcome from a refusal to serve back;
/// an outcome that came back as an error status is refused by why the engine
/// says it was not made.
async fn dispatch_create(
    state: &AppState,
    command: WireCommand,
    headers: &HeaderMap,
    operation: &OperationQuery,
    keep_until: Option<std::time::Instant>,
) -> Result<dux_core::wire::WireCommandOutcome, crate::engine_actor::WireFailure> {
    let scope = scope_from_headers(headers, &state.connections);
    let outcome = state
        .engine
        .apply_wire_kept(
            command,
            scope,
            OperationKind::AgentCreate,
            operation,
            keep_until,
        )
        .await?;
    if outcome_is_error(&outcome) {
        return Err(crate::rest_common::not_made(outcome).into());
    }
    Ok(outcome)
}

/// A refused create's answer, by its reason; refused for another create
/// running, the record following that create, named in the header, is named in
/// the body too when the client asked to follow its change.
fn create_refusal(
    failure: crate::engine_actor::WireFailure,
    followed: &OperationQuery,
) -> Response {
    let holder = match &failure {
        crate::engine_actor::WireFailure::Refused(error)
            if error.reason == dux_core::answer::Reason::CreateInFlight =>
        {
            error.operation.clone()
        }
        crate::engine_actor::WireFailure::Refused(_)
        | crate::engine_actor::WireFailure::NoAnswer
        | crate::engine_actor::WireFailure::NotSent => None,
    };
    let answer = crate::answer::Answer::from(failure);
    match holder {
        Some(operation) if followed.asked() => answer.data("operation", operation),
        Some(_) | None => answer,
    }
    .into_response()
}

async fn create_session(
    State(state): State<AppState>,
    DuxQuery(operation): DuxQuery<OperationQuery>,
    headers: HeaderMap,
    DuxJson(body): DuxJson<CreateSessionBody>,
) -> Response {
    // Idempotency replay: if this key already produced a session that still
    // exists, return it without creating another; a key another request is
    // being taken under now, or was taken under with its outcome lost, is in
    // the way.
    let key = idempotency_key(&headers);
    let mut claim = match &key {
        Some(key) => loop {
            match state.idempotency.claim(key) {
                crate::rest_common::Claimed::Mine(claim) => break Some(claim),
                crate::rest_common::Claimed::Taking => {
                    return crate::rest_common::key_still_taken();
                }
                crate::rest_common::Claimed::Unknown => {
                    return crate::rest_common::key_outcome_unknown();
                }
                crate::rest_common::Claimed::Answered(previous) => {
                    if let Some(response) =
                        replay_created_session(&state, previous.clone(), &operation).await
                    {
                        return response;
                    }
                    state.idempotency.forget(key, &previous);
                }
            }
        },
        None => None,
    };

    let command = match checked_create_command(&state, body).await {
        Ok(command) => command,
        Err(response) => return response.into_response(),
    };

    // The record answers at once, and its id is the create op (or, for a
    // from-PR create, the lookup that hands off to it and ends with the create).
    let keep_until = key
        .as_ref()
        .map(|_| std::time::Instant::now() + crate::rest_common::IDEMPOTENCY_TTL);
    if let Some(claim) = claim.as_mut() {
        claim.dispatching();
    }
    // A refusal frees the key; a lost answer keeps it.
    let outcome = match dispatch_create(&state, command, &headers, &operation, keep_until).await {
        Ok(outcome) => outcome,
        Err(failure) => {
            if let Some(claim) =
                claim.filter(|_| !matches!(failure, crate::engine_actor::WireFailure::NoAnswer))
            {
                claim.release();
            }
            return create_refusal(failure, &operation);
        }
    };
    let record = outcome.operation.as_deref();
    let made = record
        .filter(|record| !operation.asked() && record.state == OperationState::Succeeded)
        .and_then(|record| record.created.first());
    if let Some(id) = made {
        return created_response(&state, id.clone(), claim).await;
    }
    if let (Some(claim), Some(record), Some(until)) = (claim, record, keep_until) {
        claim.record_operation(&record.id, until);
    }
    operation_accepted(record)
}

/// Build the `201` for a resolved session id: record the idempotency key, set
/// `Location`, and return the session view when projectable, else the bare id.
async fn created_response(
    state: &AppState,
    id: String,
    claim: Option<crate::rest_common::KeyClaim>,
) -> Response {
    if let Some(claim) = claim {
        claim.record_made(id.clone());
    }
    let location = format!("/api/v1/sessions/{id}");
    let body = match state.engine.session(id.clone()).await {
        Ok(Some(read)) => Json(crate::workspace_routes::SessionWithTerminals::new(
            read.session,
            read.terminals,
        ))
        .into_response(),
        _ => Json(CreatedRef { id }).into_response(),
    };
    (StatusCode::CREATED, [(header::LOCATION, location)], body).into_response()
}

/// Minimal create response when the full session view is unavailable.
#[derive(Serialize)]
struct CreatedRef {
    id: String,
}

// ── Branch risk (read) ───────────────────────────────────────────────────────

/// What the delete dialog offers about the agent's branches: the current one
/// (the first box), every other one (the second box), and how much work each box
/// holds that exists on no remote.
#[derive(Serialize)]
struct BranchOfferResponse {
    /// The name of the branch the worktree was on when this was read.
    current_name: String,
    /// The branch the worktree is on, `null` when git could not read it or it
    /// is the project's own.
    current: Option<dux_core::branch_history::OfferedBranch>,
    /// What ticking only the first box loses.
    current_unpushed: Option<UnpushedPayload>,
    current_unpushed_error: Option<String>,
    /// The other branches, each still there and none the project's own.
    others: Vec<dux_core::branch_history::OfferedBranch>,
    /// What ticking only the second box loses.
    others_unpushed: Option<UnpushedPayload>,
    others_unpushed_error: Option<String>,
    /// What ticking both boxes loses.
    both_unpushed: Option<UnpushedPayload>,
    both_unpushed_error: Option<String>,
    /// Branches the agent was on that are the project's own, offered in no box.
    protected: Vec<String>,
    /// How many files in the worktree are not committed, which removing the
    /// worktree deletes, or why git could not look.
    uncommitted_files: Option<u32>,
    uncommitted_files_error: Option<String>,
    /// The folder dux does not look in, and why, when it did not count for that.
    uncommitted_files_unlooked: Option<dux_core::delete_agent_prose::NotLooked>,
}

/// The wire shape of [`dux_core::git::UnpushedCommits`].
#[derive(Serialize)]
struct UnpushedPayload {
    count: u32,
    has_remote_refs: bool,
}

fn unpushed_payload(
    answer: Result<dux_core::git::UnpushedCommits, String>,
) -> (Option<UnpushedPayload>, Option<String>) {
    match answer {
        Ok(answer) => (
            Some(UnpushedPayload {
                count: answer.count,
                has_remote_refs: answer.has_remote_refs,
            }),
            None,
        ),
        Err(reason) => (None, Some(reason)),
    }
}

/// The branches the delete dialog offers, and how much work ticking each box
/// would destroy. Answered only for a managed agent; run off the reactor.
async fn session_branch_unpushed(
    State(state): State<AppState>,
    Path(id): Path<String>,
) -> Response {
    if !id_within_bound(&id) {
        return unknown_session();
    }
    let inputs = match state.engine.session_branch_delete_inputs(id.clone()).await {
        Ok(Some(inputs)) => inputs,
        Ok(None) => return unknown_session(),
        Err(unanswered) => return unanswered.into_response(),
    };
    let offer = match tokio::task::spawn_blocking(move || {
        dux_core::branch_history::delete_branch_offer(&inputs)
    })
    .await
    {
        Ok(offer) => offer,
        Err(error) => {
            return answer::task_failed("check the agent's branches", &error).into_response();
        }
    };
    state
        .engine
        .record_offered_branches(id, offer.newly_seen.clone())
        .await;
    let (current_unpushed, current_unpushed_error) = unpushed_payload(offer.current_unpushed);
    let (others_unpushed, others_unpushed_error) = unpushed_payload(offer.others_unpushed);
    let (both_unpushed, both_unpushed_error) = unpushed_payload(offer.both_unpushed);
    let (uncommitted_files, uncommitted_files_error, uncommitted_files_unlooked) =
        uncommitted_payload(offer.uncommitted_files);
    axum::Json(BranchOfferResponse {
        current_name: offer.current_name,
        current: offer.current,
        current_unpushed,
        current_unpushed_error,
        others: offer.others,
        others_unpushed,
        others_unpushed_error,
        both_unpushed,
        both_unpushed_error,
        protected: offer.protected,
        uncommitted_files,
        uncommitted_files_error,
        uncommitted_files_unlooked,
    })
    .into_response()
}

/// The wire fields of an uncommitted-files answer: the count, why git could not count, or
/// the folder dux does not look in and why; exactly one is set.
fn uncommitted_payload(
    answer: dux_core::delete_agent_prose::UncommittedAnswer,
) -> (
    Option<u32>,
    Option<String>,
    Option<dux_core::delete_agent_prose::NotLooked>,
) {
    match answer {
        Ok(count) => (Some(count), None, None),
        Err(dux_core::delete_agent_prose::NotCounted::Failed(reason)) => (None, Some(reason), None),
        Err(dux_core::delete_agent_prose::NotCounted::NotLooked(unlooked)) => {
            (None, None, Some(unlooked))
        }
    }
}

/// How many files in an agent's worktree are not committed, on its own.
#[derive(Serialize)]
struct UncommittedFilesResponse {
    /// The count, or `null` when git could not look.
    #[serde(rename = "uncommitted_files")]
    count: Option<u32>,
    /// Why git could not look, `null` when it counted.
    #[serde(rename = "uncommitted_files_error")]
    error: Option<String>,
    /// The folder dux does not look in, and why, when it did not count for that.
    #[serde(rename = "uncommitted_files_unlooked")]
    unlooked: Option<dux_core::delete_agent_prose::NotLooked>,
}

/// How many files a worktree removal would delete with the folder, read off the
/// reactor. Unlike `branch-unpushed` it reads no branch and records nothing, so a
/// delete that follows is unchanged; a standalone agent is an unknown session.
async fn session_uncommitted_files(
    State(state): State<AppState>,
    Path(id): Path<String>,
) -> Response {
    if !id_within_bound(&id) {
        return unknown_session();
    }
    // The rename probe is the managed workspace's own worktree path; its branch is unused.
    let probe = match state.engine.rename_pushed_probe(id).await {
        Ok(Some(probe)) => probe,
        Ok(None) => return unknown_session(),
        Err(unanswered) => return unanswered.into_response(),
    };
    let answer = match tokio::task::spawn_blocking(move || probe.uncommitted_files()).await {
        Ok(answer) => answer,
        Err(error) => {
            return answer::task_failed("check uncommitted files", &error).into_response();
        }
    };
    let (count, error, unlooked) = uncommitted_payload(answer);
    axum::Json(UncommittedFilesResponse {
        count,
        error,
        unlooked,
    })
    .into_response()
}

/// What the delete dialog says about a standalone agent's folder.
#[derive(Serialize)]
struct FolderFilesResponse {
    /// Whether dux created the folder, so deleting the agent may delete it.
    created_by_dux: bool,
    /// How many files the folder holds, or why that is not known. Counted only
    /// for a folder dux created; `None` for a folder the user chose.
    files: Option<dux_core::agent_folders::FolderFiles>,
    /// Another agent using a folder dux created, by its label, which keeps the
    /// folder; `None` when no other agent uses it or the user chose it.
    shared_with: Option<String>,
}

/// `GET /api/v1/sessions/{id}/folder-files`: whether dux created a standalone agent's folder
/// and, if it did, how many files it holds and which other agent uses it. Runs off the reactor.
async fn session_folder_files(State(state): State<AppState>, Path(id): Path<String>) -> Response {
    if !id_within_bound(&id) {
        return unknown_session();
    }
    let answer = match state.engine.standalone_folder(id).await {
        Ok(answer) => answer,
        Err(unanswered) => return unanswered.into_response(),
    };
    let (path, created_by_dux, others) = match answer {
        crate::engine_actor::StandaloneFolderAnswer::UnknownSession => return unknown_session(),
        crate::engine_actor::StandaloneFolderAnswer::InWorktree => {
            return Answer::new(
                Reason::Refused,
                "This agent runs in a worktree, not in a standalone agent's folder. Check its \
                 Changes pane or worktree instead.",
            )
            .into_response();
        }
        crate::engine_actor::StandaloneFolderAnswer::Folder {
            path,
            created_by_dux,
            others,
        } => (path, created_by_dux, others),
    };
    if !created_by_dux {
        return axum::Json(FolderFilesResponse {
            created_by_dux,
            files: None,
            shared_with: None,
        })
        .into_response();
    }
    let (files, shared_with) = tokio::task::spawn_blocking(move || {
        (
            dux_core::agent_folders::count_folder_files(std::path::Path::new(&path)),
            dux_core::agent_folders::agent_sharing(&path, &others),
        )
    })
    .await
    .unwrap_or((dux_core::agent_folders::FolderFiles::Unreadable, None));
    axum::Json(FolderFilesResponse {
        created_by_dux,
        files: Some(files),
        shared_with,
    })
    .into_response()
}

#[derive(Deserialize)]
struct NewFolderQuery {
    #[serde(default)]
    name: String,
}

/// Where a new standalone agent's folder would be.
#[derive(Serialize)]
struct NewFolderResponse {
    /// The folder new agents' folders are created in, home-shortened.
    root_label: String,
    /// The folder the agent called `name` would run in, home-shortened, or
    /// `None` for an empty name.
    folder_label: Option<String>,
    /// Whether the create would refuse the name for its folder: something it
    /// would not take over is there, or an agent is recorded there. `false` when empty.
    taken: bool,
    /// The agent recorded at the folder's path, by its label, when that is
    /// why the name is taken.
    taken_by_agent: Option<String>,
}

/// `GET /api/v1/standalone-agents/new-folder?name=`: the folder a standalone agent
/// called `name` would get and whether the name is taken, by the create's own rules.
async fn standalone_new_folder(
    State(state): State<AppState>,
    DuxQuery(query): DuxQuery<NewFolderQuery>,
) -> Response {
    let typed = query.name.trim();
    if !typed.is_empty() && !dux_core::git::is_valid_agent_name(typed) {
        return Answer::prose(
            Reason::Invalid,
            dux_core::git::invalid_agent_name_refusal(typed),
        )
        .field("name")
        .into_response();
    }
    let lookup = match state.engine.new_folder_lookup(typed.to_string()).await {
        Ok(lookup) => lookup,
        Err(unanswered) => return unanswered.into_response(),
    };
    let answer = tokio::task::spawn_blocking(move || {
        let root_label = dux_core::home_path::shorten_home(&lookup.root);
        if lookup.name.is_empty() {
            return NewFolderResponse {
                root_label,
                folder_label: None,
                taken: false,
                taken_by_agent: None,
            };
        }
        let folder = dux_core::agent_folders::folder_path_for(&lookup.root, &lookup.name);
        let (taken, taken_by_agent) = match lookup.taken() {
            dux_core::agent_job::NewFolderTaken::No => (false, None),
            dux_core::agent_job::NewFolderTaken::FolderThere => (true, None),
            dux_core::agent_job::NewFolderTaken::AgentRecorded(agent) => (true, Some(agent)),
        };
        NewFolderResponse {
            root_label,
            folder_label: Some(dux_core::home_path::shorten_home(&folder)),
            taken,
            taken_by_agent,
        }
    })
    .await;
    match answer {
        Ok(answer) => axum::Json(answer).into_response(),
        Err(error) => {
            answer::task_failed("look up the standalone agent folder", &error).into_response()
        }
    }
}

/// What the rename dialog warns about under its "also rename the git branch" box.
#[derive(Serialize)]
struct BranchPushedResponse {
    /// Whether the branch has a pushed copy this clone knows of, or `null` when
    /// git could not answer; the dialog then warns only about what it does know.
    pushed: Option<bool>,
    /// Why git did not look: the agent's worktree is not what dux believes, in
    /// its own sentence; `null` when it looked.
    refused: Option<String>,
}

/// Whether renaming this agent's branch would leave a pushed copy behind on its
/// old name. A read, run off the reactor; a standalone agent is an unknown session.
async fn session_branch_pushed(State(state): State<AppState>, Path(id): Path<String>) -> Response {
    if !id_within_bound(&id) {
        return unknown_session();
    }
    let probe = match state.engine.rename_pushed_probe(id).await {
        Ok(Some(probe)) => probe,
        Ok(None) => return unknown_session(),
        Err(unanswered) => return unanswered.into_response(),
    };
    let answer = tokio::task::spawn_blocking(move || probe.branch_is_pushed()).await;
    let (pushed, refused) = match answer {
        Ok(Ok(pushed)) => (Some(pushed), None),
        Ok(Err(dux_core::engine::PushedProbeFailed::Refused(refused))) => {
            (None, Some(refused.into_prose().plain()))
        }
        Ok(Err(dux_core::engine::PushedProbeFailed::Git(_))) | Err(_) => (None, None),
    };
    axum::Json(BranchPushedResponse { pushed, refused }).into_response()
}

// ── Delete ───────────────────────────────────────────────────────────────────

#[derive(Deserialize)]
struct DeleteQuery {
    /// Also remove the agent's worktree from disk (mirrors the WS command's
    /// `delete_worktree`); defaults to false so a missing parameter deletes nothing.
    #[serde(default, rename = "delete_worktree")]
    worktree: bool,
    /// The delete dialog's "also delete the branch" answer. Absent means nobody
    /// was asked, which keeps the provenance default: dux deletes only its own.
    #[serde(default, rename = "delete_branch")]
    branch: Option<bool>,
    /// Also delete a standalone agent's folder, only when dux created it. Absent
    /// means nobody was asked: a folder dux created goes, a user's folder stays.
    #[serde(default, rename = "delete_folder")]
    folder: Option<bool>,
}

/// The most a delete's body may hold: the branch answers and their commit ids.
const DELETE_BODY_LIMIT: usize = 256 * 1024;

/// The optional JSON body of a delete: both delete-dialog boxes' answers, each
/// over the branches it pinned. Absent means the caller predates the boxes.
#[derive(Default, Deserialize)]
struct DeleteBody {
    #[serde(default)]
    branches: Option<dux_core::branch_history::BranchAnswersWire>,
}

async fn read_delete_body(body: axum::body::Body) -> Result<Vec<u8>, Box<Answer>> {
    use futures_util::StreamExt;
    let mut out = Vec::new();
    let mut stream = body.into_data_stream();
    while let Some(chunk) = stream.next().await {
        let Ok(chunk) = chunk else {
            return Err(Box::new(Answer::new(
                Reason::Invalid,
                "The agent was not deleted: the request body could not be read.",
            )));
        };
        if chunk.len() > DELETE_BODY_LIMIT.saturating_sub(out.len()) {
            return Err(Box::new(Answer::new(
                Reason::TooLarge,
                "The agent was not deleted: the request body is larger than this route takes. \
                 Make it smaller and send it again.",
            )));
        }
        out.extend_from_slice(&chunk);
    }
    Ok(out)
}

async fn delete_session(
    State(state): State<AppState>,
    Path(id): Path<String>,
    DuxQuery(q): DuxQuery<DeleteQuery>,
    DuxQuery(operation): DuxQuery<OperationQuery>,
    DuxQuery(force): DuxQuery<ForceConnectedQuery>,
    client: crate::server::SocketClient,
    request: axum::extract::Request,
) -> Response {
    if !id_within_bound(&id) {
        return unknown_session();
    }
    let (parts, body) = request.into_parts();
    let headers = parts.headers;
    let body = match read_delete_body(body).await {
        Ok(body) => body,
        Err(answer) => return answer.into_response(),
    };
    let body: DeleteBody = if body.is_empty() {
        DeleteBody::default()
    } else {
        match serde_json::from_slice(&body) {
            Ok(body) => body,
            Err(_) => {
                return Answer::new(
                    Reason::Invalid,
                    "The agent was not deleted: the request body is not valid. Send the delete \
                     dialog's branch answers as \"branches\", or omit the body.",
                )
                .into_response();
            }
        }
    };
    // Refused here, before anything is dispatched, so a malformed pin is a
    // 400 and never a delete without one.
    if let Err(reason) =
        dux_core::branch_history::BranchAnswersWire::to_request(body.branches.as_ref(), q.branch)
    {
        return Answer::new(
            Reason::Invalid,
            format!("The agent was not deleted: {reason}."),
        )
        .into_response();
    }
    if let Err(resp) = resolve_worktree(&state, id.clone()).await {
        return resp.into_response();
    }
    let command = WireCommand::DeleteSession {
        session_id: id.clone(),
        delete_worktree: q.worktree,
        delete_branch: q.branch,
        branches: body.branches,
        delete_folder: q.folder,
    };
    let result = match dispatch_guarded(
        &state,
        command,
        &headers,
        OperationKind::AgentDelete,
        &operation,
        &force,
        &client,
    )
    .await
    {
        Ok(result) => result,
        Err(refused) => return refused.into_response(),
    };
    delete_answer(result, &operation)
}

// ── Patch (rename / provider / auto-reopen) ──────────────────────────────────

/// Optional per-field session update; absent fields are untouched. `title` renames
/// the agent (an empty title clears it), `rename_branch` renames the git branch
/// with it, and a provider change takes effect on the next reconnect.
#[derive(Deserialize)]
struct PatchSessionBody {
    #[serde(default)]
    title: Option<String>,
    #[serde(default)]
    rename_branch: bool,
    #[serde(default)]
    provider: Option<String>,
    #[serde(default)]
    auto_reopen: Option<bool>,
}

/// 200 body for a session PATCH; `provider_change` is `Some("pending_reconnect")`
/// only when a provider change was asked for, since the live agent did not switch.
#[derive(Serialize)]
struct PatchSessionResponse {
    #[serde(skip_serializing_if = "Option::is_none")]
    provider_change: Option<String>,
}

/// What a request that changes several fields answers when one failed: `why` alone
/// when nothing had changed, otherwise which fields changed and which did not.
#[cfg(test)]
fn partly_applied(changed: &[&str], unchanged: &[&str], why: &str) -> String {
    let (prefix, suffix) = partly_applied_frame(changed, unchanged, why);
    format!("{prefix}{why}{suffix}")
}

/// [`partly_applied`] for a sentence with names, which stay chips.
fn partly_applied_prose(
    changed: &[&str],
    unchanged: &[&str],
    why: dux_core::prose::Prose,
) -> dux_core::prose::Prose {
    let (prefix, suffix) = partly_applied_frame(changed, unchanged, &why.plain());
    dux_core::prose::Prose::new()
        .text(prefix)
        .then(why)
        .text(suffix)
}

/// The text placed before and after `why` for [`partly_applied`].
fn partly_applied_frame(changed: &[&str], unchanged: &[&str], why: &str) -> (String, String) {
    let stop = full_stop(why);
    if changed.is_empty() {
        let rest = not_attempted(unchanged.get(1..).unwrap_or(&[]));
        return (String::new(), format!("{stop}{rest}"));
    }
    let prefix = format!(
        "Only part of this request was applied. dux changed {} and that stays changed; it did \
         not change {}. What stopped it: ",
        changed.join(" and "),
        unchanged.join(" or "),
    );
    (prefix, stop.to_string())
}

/// [`partly_applied`] for a request whose first field in `unknown` the engine
/// took and never answered, so whether it changed is not known, and whose
/// later fields were never tried.
#[cfg(test)]
fn maybe_applied(changed: &[&str], unknown: &[&str], why: &str) -> String {
    let (prefix, suffix) = maybe_applied_frame(changed, unknown, why);
    format!("{prefix}{why}{suffix}")
}

/// The text placed before and after `why` for [`maybe_applied`].
fn maybe_applied_frame(changed: &[&str], unknown: &[&str], why: &str) -> (String, String) {
    let stop = full_stop(why);
    let Some((asked, untried)) = unknown.split_first().filter(|_| !changed.is_empty()) else {
        let rest = not_attempted(unknown.get(1..).unwrap_or(&[]));
        return (String::new(), format!("{stop}{rest}"));
    };
    let untried = if untried.is_empty() {
        String::new()
    } else {
        format!(", and it did not change {}", untried.join(" or "))
    };
    let prefix = format!(
        "dux changed {} and that stays changed; it is not known whether {}{untried}. What \
         stopped it: ",
        changed.join(" and "),
        may_have_changed(asked),
    );
    (prefix, stop.to_string())
}

/// What a part dux may or may not have changed is said to be, after "it is not
/// known whether".
fn may_have_changed(part: &str) -> String {
    if part == "whether it reopens when dux starts" {
        "it now reopens when dux starts".to_string()
    } else {
        format!("it changed {part}")
    }
}

/// A full stop to append after `why` when it ends without sentence punctuation.
fn full_stop(why: &str) -> &'static str {
    if why.ends_with(['.', '!', '?']) {
        ""
    } else {
        "."
    }
}

/// `a`, `a and b`, `a, b and c`; `None` for no fields.
fn join_fields(fields: &[&str]) -> Option<String> {
    match fields {
        [] => None,
        [one] => Some((*one).to_string()),
        [init @ .., last] => Some(format!("{} and {last}", init.join(", "))),
    }
}

/// The fields never tried, after a sentence that stopped before them.
fn not_attempted(fields: &[&str]) -> String {
    join_fields(fields).map_or_default(|joined| format!(" Not attempted: {joined}."))
}

async fn patch_session(
    State(state): State<AppState>,
    Path(id): Path<String>,
    DuxQuery(operation): DuxQuery<OperationQuery>,
    DuxQuery(force_connected): DuxQuery<ForceConnectedQuery>,
    headers: HeaderMap,
    client: crate::server::SocketClient,
    DuxJson(body): DuxJson<PatchSessionBody>,
) -> Response {
    if !id_within_bound(&id) {
        return unknown_session();
    }
    if let Err(resp) = resolve_worktree(&state, id.clone()).await {
        return resp.into_response();
    }
    apply_session_fields(
        &state,
        &id,
        &headers,
        body,
        &operation,
        &force_connected,
        &client,
    )
    .await
}

/// Applies [`patch_session`]'s fields in order; a branch rename or followed
/// title-only rename goes last and answers with its record.
async fn apply_session_fields(
    state: &AppState,
    id: &str,
    headers: &HeaderMap,
    body: PatchSessionBody,
    operation: &OperationQuery,
    force_connected: &ForceConnectedQuery,
    client: &crate::server::SocketClient,
) -> Response {
    let scope = scope_from_headers(headers, &state.connections);
    let title_only = body.title.is_some() && body.auto_reopen.is_none() && body.provider.is_none();
    let recorded_title =
        body.title.is_some() && (body.rename_branch || (title_only && operation.asked()));

    // Asked once, before any field: each field is a command of its own, and
    // a request refused at its second would have applied its first.
    let mut fields: Vec<(&str, dux_core::answer::DonePart)> = Vec::new();
    if !recorded_title && body.title.is_some() {
        fields.push(("the name", dux_core::answer::DonePart::Title));
    }
    if body.auto_reopen.is_some() {
        fields.push((
            "whether it reopens when dux starts",
            dux_core::answer::DonePart::AutoReopen,
        ));
    }
    if body.provider.is_some() {
        fields.push(("the provider", dux_core::answer::DonePart::Provider));
    }
    if recorded_title {
        fields.push(("the name", dux_core::answer::DonePart::Title));
    }
    if let Some(provider) = body.provider.as_deref()
        && let Some(rejection) = unconfigured_provider_refusal(state, provider, &fields).await
    {
        return rejection;
    }
    if let Err(refused) = state
        .engine
        .admit_row_change(dux_core::engine::RowChange::Agent(id.to_string()))
        .await
    {
        return refused.into_response();
    }
    // A take-over landing between two fields still refuses the later one,
    // and the answer then says which fields had been changed already.
    let early_title = (!recorded_title).then(|| body.title.clone()).flatten();
    let (applied, provider_change) = match apply_early_session_fields(
        state,
        id,
        scope.clone(),
        early_title,
        body.auto_reopen,
        body.provider.as_deref(),
    )
    .await
    {
        Ok(done) => done,
        Err((applied, failure)) => return stopped_at(&fields, applied, &failure),
    };

    if recorded_title && let Some(title) = body.title {
        let command = WireCommand::RenameSession {
            session_id: id.to_string(),
            title,
            rename_branch: body.rename_branch,
        };
        if operation.asked() {
            return match dispatch_guarded(
                state,
                command,
                headers,
                OperationKind::AgentRename,
                operation,
                force_connected,
                client,
            )
            .await
            {
                Ok(Ok(guarded)) => operation_accepted(&guarded.record),
                Ok(Err(failure)) => stopped_at(&fields, applied, &failure),
                Err(refused) => refused.into_response(),
            };
        }
        let result = state
            .engine
            .apply_wire_recorded(command, scope, OperationKind::AgentRename)
            .await;
        let result = match result {
            Err(failure) => return stopped_at(&fields, applied, &failure),
            Ok(outcome) => Ok(outcome),
        };
        return crate::rest_common::recorded_answer(state, result, operation, |_| {
            (
                StatusCode::OK,
                Json(PatchSessionResponse { provider_change }),
            )
                .into_response()
        });
    }

    (
        StatusCode::OK,
        Json(PatchSessionResponse { provider_change }),
    )
        .into_response()
}

/// Applies the non-recorded name, auto-reopen setting and provider in order;
/// returns the count applied and provider note, or the count before a failure.
async fn apply_early_session_fields(
    state: &AppState,
    id: &str,
    scope: dux_core::statusline::StatusScope,
    title: Option<String>,
    auto_reopen: Option<bool>,
    provider: Option<&str>,
) -> Result<(usize, Option<String>), (usize, Box<crate::engine_actor::WireFailure>)> {
    let mut applied = 0;
    if let Some(title) = title {
        if let Err(e) = state
            .engine
            .apply_wire_scoped(
                WireCommand::RenameSession {
                    session_id: id.to_string(),
                    title,
                    rename_branch: false,
                },
                scope.clone(),
            )
            .await
        {
            return Err((applied, Box::new(e)));
        }
        applied += 1;
    }
    if let Some(enabled) = auto_reopen {
        if let Err(e) = state
            .engine
            .apply_wire_scoped(
                WireCommand::ToggleAgentAutoReopen {
                    session_id: id.to_string(),
                    enabled,
                },
                scope.clone(),
            )
            .await
        {
            return Err((applied, Box::new(e)));
        }
        applied += 1;
    }
    let mut provider_change = None;
    if let Some(provider) = provider {
        if let Err(e) = state
            .engine
            .apply_wire_scoped(
                WireCommand::ChangeAgentProvider {
                    session_id: id.to_string(),
                    provider: provider.to_string(),
                },
                scope,
            )
            .await
        {
            return Err((applied, Box::new(e)));
        }
        // A provider change never kills a running agent; it takes effect on the
        // next reconnect. Tell the caller so it does not assume the live switch.
        provider_change = Some("pending_reconnect".to_string());
        applied += 1;
    }
    Ok((applied, provider_change))
}

/// The refusal of a request whose provider is not configured, naming the other
/// fields as never tried; `None` when the provider is configured.
async fn unconfigured_provider_refusal(
    state: &AppState,
    provider: &str,
    fields: &[(&str, dux_core::answer::DonePart)],
) -> Option<Response> {
    let index = fields
        .iter()
        .position(|(_, field)| *field == dux_core::answer::DonePart::Provider)
        .expect("a sent provider is a field");
    let others: Vec<&str> = fields
        .iter()
        .enumerate()
        .filter(|(other, _)| *other != index)
        .map(|(_, (words, _))| *words)
        .collect();
    let not_tried: Vec<String> = fields
        .iter()
        .enumerate()
        .filter(|(other, _)| *other != index)
        .map(|(_, (_, field))| field.token().to_string())
        .collect();
    require_configured_provider(
        &state.engine,
        provider,
        dux_core::answer::Reason::Invalid,
        not_tried,
        join_fields(&others).as_deref(),
    )
    .await
    .err()
    .map(|rejection| rejection.into_response())
}

/// [`apply_session_fields`]' answer when the field at `applied` of `fields` (each
/// its words and its body field) failed, the ones before it changed.
fn stopped_at(
    fields: &[(&str, dux_core::answer::DonePart)],
    applied: usize,
    failure: &crate::engine_actor::WireFailure,
) -> Response {
    let words: Vec<&str> = fields.iter().map(|(words, _)| *words).collect();
    let named = |fields: &[(&str, dux_core::answer::DonePart)]| -> Vec<String> {
        fields
            .iter()
            .map(|(_, field)| field.token().to_string())
            .collect()
    };
    let (changed, unchanged) = words.split_at(applied);
    crate::row_asker::RowAsker::current()
        .amend_refusal(|why| partly_applied_prose(changed, unchanged, why));
    let reason = failure.reason();
    let why = match failure {
        crate::engine_actor::WireFailure::NotSent if applied > 0 => {
            crate::answer::not_sent_after_saved_sentence()
        }
        _ => failure.sentence(),
    };
    let (prefix, suffix) = match failure {
        crate::engine_actor::WireFailure::NoAnswer => maybe_applied_frame(changed, unchanged, &why),
        _ => partly_applied_frame(changed, unchanged, &why),
    };
    let message = format!("{prefix}{why}{suffix}");
    let mut answer = crate::answer::Answer::new(reason, message);
    if let crate::engine_actor::WireFailure::Refused(error) = failure {
        if let Some(segments) = &error.segments {
            let prose = dux_core::prose::Prose::new()
                .text(&prefix)
                .then(dux_core::prose::Prose::from_segments(segments.to_vec()))
                .text(&suffix);
            answer = answer.segments(prose.into_segments());
        }
        if let Some(subject) = error.subject {
            answer = answer.subject(subject);
        }
        if let Some(operation) = &error.operation {
            answer = answer.operation(operation.clone());
        }
        if let Some(attached) = &error.attached {
            answer = answer.data("blockers", crate::rest_common::blockers_with_keys(attached));
        }
    }
    answer
        .field(fields[applied].1.token())
        .done(fields[..applied].iter().map(|(_, field)| *field))
        .not_tried(named(&fields[applied + 1..]))
        .into_response()
}

// ── Reconnect ────────────────────────────────────────────────────────────────

#[derive(Deserialize)]
struct ReconnectBody {
    /// Force a fresh session (tear down any running provider, no resume args).
    /// Defaults to false (resume the prior conversation when supported).
    #[serde(default)]
    force: bool,
}

async fn reconnect_session(
    State(state): State<AppState>,
    Path(id): Path<String>,
    DuxQuery(operation): DuxQuery<OperationQuery>,
    DuxQuery(force_connected): DuxQuery<ForceConnectedQuery>,
    client: crate::server::SocketClient,
    headers: HeaderMap,
    body: Option<DuxJson<ReconnectBody>>,
) -> Response {
    if !id_within_bound(&id) {
        return unknown_session();
    }
    if let Err(resp) = resolve_worktree(&state, id.clone()).await {
        return resp.into_response();
    }
    let force = body.is_some_and(|DuxJson(b)| b.force);
    let command = WireCommand::ReconnectSession {
        session_id: id,
        force,
    };
    // Only a forced restart ends what is running; the engine guards just that.
    let result = match dispatch_guarded(
        &state,
        command,
        &headers,
        OperationKind::AgentStart,
        &operation,
        &force_connected,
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

// ── Rerun startup command ────────────────────────────────────────────────────

/// Re-run the agent's project startup command in its worktree; a missing
/// project or command is refused. The record ends with the run.
async fn rerun_startup_command(
    State(state): State<AppState>,
    Path(id): Path<String>,
    DuxQuery(operation): DuxQuery<OperationQuery>,
    DuxQuery(force_connected): DuxQuery<ForceConnectedQuery>,
    client: crate::server::SocketClient,
    headers: HeaderMap,
) -> Response {
    if !id_within_bound(&id) {
        return unknown_session();
    }
    if let Err(resp) = resolve_worktree(&state, id.clone()).await {
        return resp.into_response();
    }
    let result = match dispatch_guarded(
        &state,
        WireCommand::RerunStartupCommand { session_id: id },
        &headers,
        OperationKind::StartupRerun,
        &operation,
        &force_connected,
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

// ── Kill (detach a running agent) ────────────────────────────────────────────

/// Body of `POST /api/v1/sessions/:id/kill`. Optional: no body is the polite
/// path.
#[derive(Deserialize)]
struct KillSessionBody {
    /// End the processes at once instead of asking them to shut down and waiting
    /// the configured grace; only the Task Manager's "Force stop" sends it.
    #[serde(default)]
    force: bool,
}

/// Detach the agent whole: stop every tab's provider process without deleting the
/// session or worktree, marking it Detached so it can reconnect. Deliberately no
/// `resolve_worktree`: a hung agent whose worktree is gone must still be killable.
async fn kill_session(
    State(state): State<AppState>,
    Path(id): Path<String>,
    DuxQuery(operation): DuxQuery<OperationQuery>,
    DuxQuery(force_connected): DuxQuery<ForceConnectedQuery>,
    client: crate::server::SocketClient,
    headers: HeaderMap,
    body: Option<DuxJson<KillSessionBody>>,
) -> Response {
    if !id_within_bound(&id) {
        return unknown_session();
    }
    // Absent body means the polite path, which is what every per-agent gesture
    // sends; only the panic button asks for `force`.
    let force = body.is_some_and(|DuxJson(b)| b.force);
    let command = WireCommand::DetachAgent {
        session_id: id,
        force,
    };
    let result = match dispatch_guarded(
        &state,
        command,
        &headers,
        OperationKind::AgentStop,
        &operation,
        &force_connected,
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

/// Body of `POST /api/v1/sessions/:id/recreate-working-copy`. Optional: no body
/// recreates the copy and leaves every running tab alone.
#[derive(Deserialize)]
struct RecreateWorkingCopyBody {
    /// The confirmation's restart checkbox: after a successful checkout, stop the
    /// running tabs that cannot follow the folder, then start them again.
    #[serde(default)]
    restart_tabs: bool,
}

/// Check a managed agent's branch out again at the path its working copy used to
/// occupy. Like the kill route it calls no `resolve_worktree`: a gone directory is
/// the case this exists for. A restart stops tabs, so it goes through the guard.
/// The record ends with the checkout, or with the restart it asked for.
async fn recreate_working_copy(
    State(state): State<AppState>,
    Path(id): Path<String>,
    DuxQuery(operation): DuxQuery<OperationQuery>,
    DuxQuery(force_connected): DuxQuery<ForceConnectedQuery>,
    client: crate::server::SocketClient,
    headers: HeaderMap,
    body: Option<DuxJson<RecreateWorkingCopyBody>>,
) -> Response {
    if !id_within_bound(&id) {
        return unknown_session();
    }
    let restart_tabs = body.is_some_and(|DuxJson(body)| body.restart_tabs);
    if operation.asked() {
        // A followed recreate asks first whether dux knows the agent; the
        // engine refuses an unknown id with the same 404 when the change is
        // not followed.
        match state.engine.session(id.clone()).await {
            Err(unanswered) => return unanswered.into_response(),
            Ok(None) => return unknown_session(),
            Ok(Some(_)) => {}
        }
    }
    let command = WireCommand::RecreateWorkingCopy {
        session_id: id,
        restart_tabs,
    };
    let result = match dispatch_guarded(
        &state,
        command,
        &headers,
        OperationKind::AgentRecreate,
        &operation,
        &force_connected,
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

/// How long a look at an agent's folder may take before the answer says dux
/// could not look; a stat on a hung mount can block.
const WORKING_COPY_LOOK_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(10);

/// What `GET /api/v1/sessions/:id/working-copy` found at a managed agent's folder.
#[derive(Serialize)]
struct WorkingCopyLook {
    /// Whether the folder is gone from disk.
    missing: bool,
}

/// Look at a managed agent's folder now, off the reactor, and keep the verdict,
/// so a client with no browser showing the agent learns whether it is gone. A
/// standalone agent is an unknown session, as on the other managed-only reads.
async fn session_working_copy(State(state): State<AppState>, Path(id): Path<String>) -> Response {
    if !id_within_bound(&id) {
        return unknown_session();
    }
    let copies = match state.engine.managed_working_copies(vec![id.clone()]).await {
        Ok(copies) => copies,
        Err(unanswered) => return unanswered.into_response(),
    };
    let Some((_, worktree, known)) = copies.into_iter().next() else {
        return unknown_session();
    };
    let began = std::time::Instant::now();
    let looked = tokio::time::timeout(
        WORKING_COPY_LOOK_TIMEOUT,
        tokio::task::spawn_blocking(move || dux_core::git::managed_worktree_status(&worktree)),
    )
    .await;
    let observed = match looked {
        Ok(Ok(observed)) => observed,
        Ok(Err(join)) => {
            return answer::task_failed("look at the agent's working copy", &join).into_response();
        }
        Err(_) => {
            return Answer::new(
                Reason::Unavailable,
                "dux could not look at the agent's working copy within 10 seconds. Check that \
                 its disk answers, then try again.",
            )
            .into_response();
        }
    };
    if observed != known {
        let applied = match state
            .engine
            .record_managed_worktree_status(id.clone(), observed, began)
            .await
        {
            Ok(applied) => applied,
            Err(unanswered) => return unanswered.into_response(),
        };
        if applied && !observed.changes_panel_works() {
            state.changes.empty_for_missing_folder(&id).await;
        }
    }
    axum::Json(WorkingCopyLook {
        missing: observed == dux_core::git::FolderRepoStatus::Missing,
    })
    .into_response()
}

// ── Pull requests ────────────────────────────────────────────────────────────

/// Body of `POST /api/v1/sessions/:id/pull-requests`: the raw reference text
/// the user typed (a PR URL, `#123`, `owner/repo#123`, or a bare number).
#[derive(Deserialize)]
struct AttachPullRequestBody {
    pr: String,
}

/// Attach a pull request to a session beside the ones it has; dispatch only, with
/// the outcome riding the status stream and the next pushed workspace document.
/// It answers `202` with its record whether or not `?operation=1` asks for it.
async fn attach_pull_request(
    State(state): State<AppState>,
    Path(id): Path<String>,
    DuxQuery(_): DuxQuery<OperationQuery>,
    headers: HeaderMap,
    DuxJson(raw): DuxJson<serde_json::Value>,
) -> Response {
    if !id_within_bound(&id) {
        return unknown_session();
    }
    // Existence first, before the body is read as an attach: the dispatch
    // checks the gh gate before its session lookup, which would turn an
    // unknown id into a 400.
    match state.engine.session(id.clone()).await {
        Err(unanswered) => return unanswered.into_response(),
        Ok(None) => return unknown_session(),
        Ok(Some(_)) => {}
    }
    let body: AttachPullRequestBody = match crate::rest_common::body_as(raw) {
        Ok(body) => body,
        Err(invalid) => return invalid.into_response(),
    };
    match state
        .engine
        .attach_pull_request(
            id,
            body.pr,
            scope_from_headers(&headers, &state.connections),
        )
        .await
    {
        // The handler must not block on the `gh` lookup; the record, which
        // shares the lookup's keyed op id, is how a client learns how it ended.
        Ok(record) => operation_accepted(&record),
        Err(e) => refusal(e),
    }
}

/// Run one synchronous pull-request change: `200` with its status, or with
/// `?operation=1` the `202` and the record it finished inside the call; a
/// change dux did not make is answered by why, and one it holds without having
/// saved it names `change`, the route's last path segment, in `x-dux-done`.
async fn change_pull_requests(
    state: &AppState,
    headers: &HeaderMap,
    operation: &OperationQuery,
    id: &str,
    command: WireCommand,
    kind: OperationKind,
    change: dux_core::answer::DonePart,
) -> Response {
    if !id_within_bound(id) {
        return unknown_session();
    }
    let scope = scope_from_headers(headers, &state.connections);
    let dispatched = if operation.asked() {
        state.engine.apply_wire_asked(command, scope, kind).await
    } else {
        state.engine.apply_wire_recorded(command, scope, kind).await
    };
    crate::rest_common::recorded_answer_applying(
        state,
        dispatched,
        operation,
        Some(change),
        |outcome| Json(outcome.status).into_response(),
    )
}

/// Body of the routes that change one pull request: which one.
type PullRequestBody = dux_core::viewmodel::PrKeyView;

/// `POST /api/v1/sessions/:id/pull-requests/detach`: detach one attached pull
/// request. One dux also found stays, as found.
async fn detach_pull_request(
    State(state): State<AppState>,
    Path(id): Path<String>,
    DuxQuery(operation): DuxQuery<OperationQuery>,
    headers: HeaderMap,
    DuxJson(pr): DuxJson<PullRequestBody>,
) -> Response {
    let command = WireCommand::DetachPullRequest {
        session_id: id.clone(),
        pr,
    };
    change_pull_requests(
        &state,
        &headers,
        &operation,
        &id,
        command,
        OperationKind::PrDetach,
        dux_core::answer::DonePart::Detach,
    )
    .await
}

/// `POST /api/v1/sessions/:id/pull-requests/hide`: put one found pull request
/// out of sight.
async fn hide_pull_request(
    State(state): State<AppState>,
    Path(id): Path<String>,
    DuxQuery(operation): DuxQuery<OperationQuery>,
    headers: HeaderMap,
    DuxJson(pr): DuxJson<PullRequestBody>,
) -> Response {
    let command = WireCommand::HidePullRequest {
        session_id: id.clone(),
        pr,
    };
    change_pull_requests(
        &state,
        &headers,
        &operation,
        &id,
        command,
        OperationKind::PrHide,
        dux_core::answer::DonePart::Hide,
    )
    .await
}

/// `POST /api/v1/sessions/:id/pull-requests/show`: show a hidden pull request
/// again.
async fn show_pull_request(
    State(state): State<AppState>,
    Path(id): Path<String>,
    DuxQuery(operation): DuxQuery<OperationQuery>,
    headers: HeaderMap,
    DuxJson(pr): DuxJson<PullRequestBody>,
) -> Response {
    let command = WireCommand::ShowPullRequest {
        session_id: id.clone(),
        pr,
    };
    change_pull_requests(
        &state,
        &headers,
        &operation,
        &id,
        command,
        OperationKind::PrShow,
        dux_core::answer::DonePart::Show,
    )
    .await
}

#[derive(Deserialize)]
struct PullRequestSortBody {
    /// `automatic` (or `auto`) | `manual`.
    mode: dux_core::wire::PullRequestSort,
}

/// `PUT /api/v1/sessions/:id/pull-requests/sort`: order the agent's pull
/// requests automatically or in the user's own order.
async fn set_pull_request_sort(
    State(state): State<AppState>,
    Path(id): Path<String>,
    DuxQuery(operation): DuxQuery<OperationQuery>,
    headers: HeaderMap,
    DuxJson(body): DuxJson<PullRequestSortBody>,
) -> Response {
    let command = WireCommand::SetPullRequestSort {
        session_id: id.clone(),
        mode: body.mode,
    };
    change_pull_requests(
        &state,
        &headers,
        &operation,
        &id,
        command,
        OperationKind::PrSort,
        dux_core::answer::DonePart::Sort,
    )
    .await
}

#[derive(Deserialize)]
struct MovePullRequestBody {
    pr: PullRequestBody,
    /// `top` | `up` | `down`, or a position counted from 1.
    to: dux_core::wire::PullRequestMove,
}

/// `POST /api/v1/sessions/:id/pull-requests/move`: move one shown pull
/// request in the agent's order.
async fn move_pull_request(
    State(state): State<AppState>,
    Path(id): Path<String>,
    DuxQuery(operation): DuxQuery<OperationQuery>,
    headers: HeaderMap,
    DuxJson(body): DuxJson<MovePullRequestBody>,
) -> Response {
    let command = WireCommand::MovePullRequest {
        session_id: id.clone(),
        pr: body.pr,
        to: body.to,
    };
    change_pull_requests(
        &state,
        &headers,
        &operation,
        &id,
        command,
        OperationKind::PrMove,
        dux_core::answer::DonePart::Move,
    )
    .await
}

#[derive(Deserialize)]
struct ReorderPullRequestsBody {
    order: Vec<PullRequestBody>,
}

/// `PUT /api/v1/sessions/:id/pull-requests/order`: put the shown pull
/// requests in the order a drag left them.
async fn reorder_pull_requests(
    State(state): State<AppState>,
    Path(id): Path<String>,
    DuxQuery(operation): DuxQuery<OperationQuery>,
    headers: HeaderMap,
    DuxJson(body): DuxJson<ReorderPullRequestsBody>,
) -> Response {
    let command = WireCommand::ReorderPullRequests {
        session_id: id.clone(),
        order: body.order,
    };
    change_pull_requests(
        &state,
        &headers,
        &operation,
        &id,
        command,
        OperationKind::PrMove,
        dux_core::answer::DonePart::Order,
    )
    .await
}

/// `POST /api/v1/sessions/:id/pull-requests/refresh`: ask GitHub about the
/// agent's pull requests now. `200` once the refresh is under way or already
/// running; how it ends rides the status stream, and the rows it changed the
/// next workspace document.
async fn refresh_pull_requests(
    State(state): State<AppState>,
    Path(id): Path<String>,
    headers: HeaderMap,
) -> Response {
    if !id_within_bound(&id) {
        return unknown_session();
    }
    match state
        .engine
        .apply_wire_scoped(
            WireCommand::RefreshPullRequests { session_id: id },
            scope_from_headers(&headers, &state.connections),
        )
        .await
    {
        Ok(_) => axum::http::StatusCode::OK.into_response(),
        Err(e) => refusal(e),
    }
}

/// `GET /api/v1/sessions/:id/pull-requests/branches`: every branch the agent's
/// worktree has been on, the one checked out now first, with its pull requests.
async fn pull_request_branches(State(state): State<AppState>, Path(id): Path<String>) -> Response {
    if !id_within_bound(&id) {
        return unknown_session();
    }
    match state.engine.pull_request_branches(id).await {
        Ok(view) => Json(view).into_response(),
        // A read the engine took and never answered changed nothing.
        Err(crate::engine_actor::WireFailure::NoAnswer) => {
            crate::engine_actor::Unanswered::NoAnswer.into_response()
        }
        Err(e) => refusal(e),
    }
}

// ── Reorder ──────────────────────────────────────────────────────────────────

#[derive(Deserialize)]
struct ReorderGlobalBody {
    session_ids: Vec<String>,
}

/// `POST /api/v1/sessions/reorder-global`. The flat model's drag: reorder every
/// agent as one global list. `session_ids` must be the complete session set.
async fn reorder_agents(
    State(state): State<AppState>,
    headers: HeaderMap,
    DuxJson(body): DuxJson<ReorderGlobalBody>,
) -> Response {
    unrecorded_answer(
        state
            .engine
            .apply_wire_scoped(
                WireCommand::ReorderAgents {
                    session_ids: body.session_ids,
                },
                scope_from_headers(&headers, &state.connections),
            )
            .await,
        |_| StatusCode::OK.into_response(),
    )
}

/// `POST /api/v1/sidebar/order`. Place a row in the sidebar in one step: the
/// agent order, the terminal order, the project and standalone rows' places and
/// the sort, all refused whole when any list is no longer the one sent.
async fn apply_sidebar_order(
    State(state): State<AppState>,
    DuxQuery(operation): DuxQuery<OperationQuery>,
    headers: HeaderMap,
    DuxJson(order): DuxJson<dux_core::wire::SidebarOrder>,
) -> Response {
    let command = WireCommand::ApplySidebarOrder { order };
    let scope = scope_from_headers(&headers, &state.connections);
    if operation.asked() {
        return recorded_answer(
            &state,
            state
                .engine
                .apply_wire_asked(command, scope, OperationKind::SidebarMove)
                .await,
            &operation,
            |_| StatusCode::OK.into_response(),
        );
    }
    unrecorded_answer(state.engine.apply_wire_scoped(command, scope).await, |_| {
        StatusCode::OK.into_response()
    })
}

// ── Helpers ──────────────────────────────────────────────────────────────────

// ── Pull-request reference resolution ────────────────────────────────────────

/// What the client typed into the pull-request field.
#[derive(Deserialize)]
struct ResolvePullRequestBody {
    reference: String,
}

/// One project that is a checkout of the repository the reference names.
#[derive(Serialize)]
struct PullRequestProjectMatch {
    id: String,
    name: String,
}

/// The answer: what the reference named, which projects have it, and whether the
/// answer is complete. `uninspected` stops the "none" branch from claiming more
/// than dux knows: a project it never compared is an unknown, not a non-match.
#[derive(Serialize)]
struct ResolvePullRequestReply {
    /// `host/owner/repo`, or `owner/repo` when the reference named no host.
    /// Absent for a bare number, which names no repository at all.
    repository: Option<String>,
    /// The pull request number, when the reference carried one.
    number: Option<u64>,
    projects: Vec<PullRequestProjectMatch>,
    /// How many projects dux could not inspect at all.
    uninspected_count: usize,
    /// A clause naming what could not be checked, grouped by reason so both
    /// surfaces word it identically; `null` when every project was inspected.
    uninspected_summary: Option<String>,
    /// Present on a zero-match answer for a reference dux could offer to clone:
    /// the address, the pull request's own facts, as `gh` just reported them.
    #[serde(skip_serializing_if = "Option::is_none")]
    clone: Option<dux_core::pr_reference::PullRequestCloneFacts>,
    /// Present when an offer was possible but `gh` could not look the pull request
    /// up: the lookup's sentence. The answer is still a 200 with its projects.
    #[serde(skip_serializing_if = "Option::is_none")]
    clone_unavailable: Option<String>,
}

fn gh_gate_answer(
    github_integration: dux_core::engine::GithubIntegration,
    gh_status: dux_core::model::GhStatus,
) -> Option<Response> {
    if github_integration == dux_core::engine::GithubIntegration::Disabled {
        return Some(
            Answer::new(
                Reason::Refused,
                "GitHub integration is turned off. Enable GitHub integration in settings, then \
                 try again.",
            )
            .into_response(),
        );
    }
    match gh_status {
        dux_core::model::GhStatus::Available => None,
        dux_core::model::GhStatus::NotInstalled => Some(
            Answer::prose(
                Reason::Refused,
                Prose::new()
                    .text("GitHub pull request lookups require the ")
                    .name("gh")
                    .text(" CLI. Install ")
                    .name("gh")
                    .text(" and sign in with ")
                    .name("gh auth login")
                    .text(", then try again."),
            )
            .into_response(),
        ),
        dux_core::model::GhStatus::NotAuthenticated => Some(
            Answer::prose(
                Reason::Refused,
                Prose::new()
                    .text("GitHub pull request lookups require an authenticated ")
                    .name("gh")
                    .text(" CLI. Sign in with ")
                    .name("gh auth login")
                    .text(", then try again."),
            )
            .into_response(),
        ),
        dux_core::model::GhStatus::Unreachable | dux_core::model::GhStatus::Unknown => Some(
            Answer::prose(
                Reason::Unavailable,
                Prose::new()
                    .text("Could not reach GitHub through ")
                    .name("gh")
                    .text(
                        " right now. Wait a moment or recheck GitHub integration, then try again.",
                    ),
            )
            .into_response(),
        ),
    }
}

/// Read a typed pull-request reference and match it against every project's
/// configured address. The parse is pure and answers inline; the match shells out
/// to git, so it runs in `spawn_blocking`.
async fn resolve_pull_request_reference(
    State(state): State<AppState>,
    DuxJson(body): DuxJson<ResolvePullRequestBody>,
) -> Response {
    let reference = match dux_core::pr_reference::parse_typed_reference(&body.reference) {
        Ok(reference) => reference,
        Err(message) => {
            return Answer::status_text(Reason::Invalid, message)
                .field("reference")
                .into_response();
        }
    };
    // A bare number names no repository, so there is nothing a git call could
    // find; refused with the reason rather than an empty match set.
    if reference.owner_repo.is_none() {
        return Answer::prose(
            Reason::Invalid,
            Prose::new()
                .text(
                    "A pull request number on its own does not say which repository it is in. \
                     Paste a link, type ",
                )
                .name("owner/repo#123")
                .text(", or choose an existing project first."),
        )
        .field("reference")
        .into_response();
    }

    let inputs = match state.engine.pull_request_resolution_inputs().await {
        Ok(inputs) => inputs,
        Err(unanswered) => return unanswered.into_response(),
    };
    let crate::engine_actor::PullRequestResolutionInputs {
        projects,
        policy,
        protocols,
        gh_program,
        github_integration,
        gh_status,
        ..
    } = inputs;
    // The same gate the create carries: a raw or stale client must not reach a
    // resolution the create would then refuse.
    if let Some(refusal) = gh_gate_answer(github_integration, gh_status) {
        return refusal;
    }
    if let Some(host) = reference.host.as_deref()
        && !policy.allows(host)
    {
        return Answer::status_text(Reason::Refused, dux_core::gh::host_not_signed_in(host))
            .into_response();
    }

    let repository = reference.repository_label();
    let number = reference.number;
    let offer = dux_core::pr_reference::pull_request_clone_offer(&reference, &policy, &protocols);
    match tokio::task::spawn_blocking(move || {
        let resolution =
            dux_core::pr_reference::resolve_reference_projects(&reference, &projects, &policy);
        // The lookup shells out to `gh`, so it runs here and only when it can
        // matter: no project has the repository and an offer is possible.
        let lookup = match offer {
            Some(offer) if resolution.matches.is_empty() => Some(
                dux_core::pr_reference::look_up_clone_offer(&gh_program, offer),
            ),
            _ => None,
        };
        (resolution, lookup)
    })
    .await
    {
        Ok((resolution, lookup)) => {
            let (clone, clone_unavailable) = match lookup {
                Some(Ok(clone)) => (Some(clone), None),
                // Relayed `gh` text, so its bidirectional-text controls go.
                Some(Err(sentence)) => (None, Some(dux_core::bidi::strip_bidi_controls(&sentence))),
                None => (None, None),
            };
            Json(ResolvePullRequestReply {
                repository,
                number,
                uninspected_count: resolution.uninspected.len(),
                uninspected_summary: resolution.uninspected_summary(),
                clone,
                clone_unavailable,
                projects: resolution
                    .matches
                    .into_iter()
                    .map(|project| PullRequestProjectMatch {
                        id: project.id,
                        name: project.name,
                    })
                    .collect(),
            })
            .into_response()
        }
        Err(error) => {
            answer::task_failed("resolve the pull request reference", &error).into_response()
        }
    }
}

/// The folder a pull request's repository would be cloned into or added from,
/// and the repository it should hold.
#[derive(Deserialize)]
struct PullRequestCloneDestinationBody {
    path: String,
    host: String,
    owner_repo: String,
    /// The pull request's number, head branch and head commit, which let a
    /// checkout's answer say whether the agent will need a review copy.
    #[serde(default)]
    number: Option<u64>,
    #[serde(default)]
    head_branch: Option<String>,
    #[serde(default)]
    head_oid: Option<String>,
    /// The name the agent would get. Only a name spelled like a review copy of the
    /// branch needs one; absent, the answer is the branch's.
    #[serde(default)]
    agent_name: Option<String>,
}

/// What the folder holds: `free` for a clone, `checkout` for an add. `path` is
/// the folder as dux will use it.
#[derive(Serialize)]
struct PullRequestCloneDestinationReply {
    state: &'static str,
    path: String,
    /// For a checkout, and only when the request named the pull request's branch:
    /// whether the agent will need a review copy. Nothing is fetched to find out.
    #[serde(skip_serializing_if = "Option::is_none")]
    review_copy: Option<dux_core::status_text::ReviewCopyOutlook>,
}

/// Say what a folder holds for a pull request's repository, so the client can
/// offer the clone or add that will run. A read; git runs off the async reactor.
async fn check_pull_request_clone_destination(
    State(state): State<AppState>,
    DuxJson(body): DuxJson<PullRequestCloneDestinationBody>,
) -> Response {
    if body.path.trim().is_empty() {
        return Answer::new(
            Reason::Invalid,
            "Choose a destination folder path before continuing.",
        )
        .field("path")
        .into_response();
    }
    let inputs = match state.engine.pull_request_resolution_inputs().await {
        Ok(inputs) => inputs,
        Err(unanswered) => return unanswered.into_response(),
    };
    if let Some(refusal) = gh_gate_answer(inputs.github_integration, inputs.gh_status) {
        return refusal;
    }
    let target = dux_core::pr_reference::PullRequestCloneTarget {
        host: body.host,
        owner_repo: body.owner_repo,
        number: 0,
    };
    let (number, head_branch, head_oid) = (body.number, body.head_branch, body.head_oid);
    let typed_name = body
        .agent_name
        .as_deref()
        .map(str::trim)
        .filter(|name| !name.is_empty() && Some(*name) != head_branch.as_deref())
        .map(str::to_string);
    let worktrees_root = inputs.worktrees_root.clone();
    match tokio::task::spawn_blocking(move || {
        let projects: Vec<&str> = inputs.projects.iter().map(|p| p.path.as_str()).collect();
        // The review copy question is asked only when the request names the
        // pull request's number and branch.
        let review = match (number, head_branch.as_deref()) {
            (Some(number), Some(head_branch)) => {
                Some(dux_core::clone_project::FolderReviewCopyQuery {
                    worktrees_root: &worktrees_root,
                    number,
                    head_branch,
                    head_commit: head_oid.as_deref(),
                    agent_name: typed_name.as_deref(),
                })
            }
            _ => None,
        };
        dux_core::clone_project::check_pr_destination(
            &body.path,
            &target,
            &inputs.policy,
            &projects,
            review,
        )
    })
    .await
    {
        Ok(Ok(check)) => Json(PullRequestCloneDestinationReply {
            state: match check.state {
                dux_core::clone_project::PrDestination::Free => "free",
                dux_core::clone_project::PrDestination::Checkout => "checkout",
            },
            path: check.path.to_string_lossy().into_owned(),
            review_copy: check.review_copy,
        })
        .into_response(),
        Ok(Err(refused)) => Answer::status_text(Reason::Refused, refused).into_response(),
        Err(error) => {
            answer::task_failed("check the clone destination folder", &error).into_response()
        }
    }
}

#[cfg(test)]
mod tests {
    use axum::body::to_bytes;
    use axum::http::{Request, StatusCode};
    use tower::ServiceExt;

    use crate::test_support::router_no_auth;

    /// The command line reads the folder dux did not look in, and why, from what the server
    /// sends for it, on both routes that answer an uncommitted-files count.
    #[test]
    fn the_command_line_reads_an_unlooked_folder_from_both_answers() {
        let unlooked = dux_core::delete_agent_prose::NotLooked {
            folder: "~/worktrees/otter".to_string(),
            why: dux_core::delete_agent_prose::Unlooked::RecordUnread,
        };
        let answer = Err(dux_core::delete_agent_prose::NotCounted::NotLooked(
            unlooked.clone(),
        ));
        let (count, error, sent) = super::uncommitted_payload(answer.clone());
        let files = serde_json::to_string(&super::UncommittedFilesResponse {
            count,
            error: error.clone(),
            unlooked: sent.clone(),
        })
        .unwrap();
        let offer = serde_json::to_string(&super::BranchOfferResponse {
            current_name: "otter".to_string(),
            current: None,
            current_unpushed: None,
            current_unpushed_error: None,
            others: Vec::new(),
            others_unpushed: None,
            others_unpushed_error: None,
            both_unpushed: None,
            both_unpushed_error: None,
            protected: Vec::new(),
            uncommitted_files: count,
            uncommitted_files_error: error,
            uncommitted_files_unlooked: sent,
        })
        .unwrap();

        assert_eq!(
            dux_core::client::workspace::uncommitted_files_reply_for_tests(&files),
            answer
        );
        assert_eq!(
            dux_core::client::workspace::branch_offer_uncommitted_files_for_tests(&offer),
            answer
        );
    }

    /// A request refused at a later field says what it had changed by then,
    /// in the answer the refusal is sent with, keeping the sentence's names as
    /// chips; one refused before any change keeps the refusal as it was.
    #[test]
    fn a_request_stopped_partway_says_what_it_changed() {
        use dux_core::prose::{Prose, ProseSegment};

        let asker = crate::row_asker::RowAsker::default();
        assert!(!asker.amend_refusal(|_| unreachable!("nothing was refused")));
        asker.refuse(
            Prose::new()
                .text("This agent is driven from ")
                .name("Firefox on Linux")
                .text("."),
        );
        assert_eq!(
            super::partly_applied(&[], &["the name"], "Another device drives it."),
            "Another device drives it."
        );
        assert!(asker.amend_refusal(|why| {
            super::partly_applied_prose(&["the name"], &["the provider"], why)
        }));
        let mut names: Vec<String> = Vec::new();
        let mut message = String::new();
        assert!(asker.amend_refusal(|why| {
            message = why.plain();
            names = why
                .segments()
                .iter()
                .filter_map(|segment| match segment {
                    ProseSegment::Name { name, .. } => Some(name.clone()),
                    ProseSegment::Text(_) => None,
                })
                .collect();
            why
        }));
        assert!(message.contains("dux changed the name"), "{message}");
        assert!(message.contains("did not change the provider"), "{message}");
        assert!(
            message.ends_with("This agent is driven from Firefox on Linux."),
            "{message}"
        );
        assert_eq!(names, vec!["Firefox on Linux"]);
    }

    /// An agent field the engine refused answers with everything the refusal
    /// carried: its reason and status, its subject, the record in the way, the
    /// field it stopped at, and the names in its sentence.
    #[tokio::test]
    async fn a_refused_agent_field_keeps_what_the_refusal_carried() {
        use dux_core::answer::{Reason, Subject};
        use dux_core::prose::Prose;

        let prose = Prose::new()
            .text("The agent ")
            .name("p1")
            .text(" is not there.");
        let failure = crate::engine_actor::WireFailure::Refused(crate::engine_actor::WireError {
            message: "The agent p1 is not there.".to_string(),
            segments: Some(prose.into_segments().into_boxed_slice()),
            reason: Reason::Unknown,
            subject: Some(Subject::Session),
            field: None,
            operation: Some("op-7".to_string()),
            attached: None,
        });

        let response = super::stopped_at(
            &[
                ("the name", dux_core::answer::DonePart::Title),
                ("the provider", dux_core::answer::DonePart::Provider),
            ],
            1,
            &failure,
        );

        assert_eq!(response.status(), StatusCode::NOT_FOUND);
        assert_eq!(
            response.headers()[dux_core::answer::REASON_HEADER],
            "unknown"
        );
        assert_eq!(
            response.headers()[dux_core::answer::SUBJECT_HEADER],
            "session"
        );
        assert_eq!(
            response.headers()[dux_core::client::stated::OPERATION_HEADER],
            "op-7"
        );
        assert_eq!(
            response.headers()[dux_core::client::stated::FIELD_HEADER],
            "provider"
        );
        assert_eq!(
            response.headers()[dux_core::client::stated::DONE_HEADER],
            "title"
        );
        assert!(
            !response
                .headers()
                .contains_key(dux_core::client::stated::NOT_TRIED_HEADER)
        );
        let bytes = to_bytes(response.into_body(), 64 * 1024).await.unwrap();
        let body: serde_json::Value = serde_json::from_slice(&bytes).unwrap();
        assert_eq!(body["error"], "unknown", "{body}");
        assert_eq!(
            body["message"],
            "Only part of this request was applied. dux changed the name and that stays \
             changed; it did not change the provider. What stopped it: The agent p1 is not \
             there."
        );
        assert_eq!(body["segments"][1]["name"], "p1", "{body}");
    }

    /// Stopping at the first, middle, or last field, with or without a full
    /// stop on the engine's sentence, never panics and sends `segments` whose
    /// plain text equals `message`.
    #[tokio::test]
    async fn stopped_at_segments_always_spell_the_message() {
        use dux_core::answer::Reason;
        use dux_core::prose::{Prose, ProseSegment};

        let fields = [
            ("the name", dux_core::answer::DonePart::Title),
            (
                "whether it reopens when dux starts",
                dux_core::answer::DonePart::AutoReopen,
            ),
            ("the provider", dux_core::answer::DonePart::Provider),
        ];
        let refusals = [
            Prose::new().text("The agent ").name("p1").text(" is busy."),
            Prose::new().text("The agent ").name("p1").text(" is busy"),
        ];

        for applied in 0..fields.len() {
            for prose in &refusals {
                let failure =
                    crate::engine_actor::WireFailure::Refused(crate::engine_actor::WireError {
                        message: prose.plain(),
                        segments: Some(prose.segments().to_vec().into_boxed_slice()),
                        reason: Reason::InTheWay,
                        subject: None,
                        field: None,
                        operation: None,
                        attached: None,
                    });
                let response = super::stopped_at(&fields, applied, &failure);
                let bytes = to_bytes(response.into_body(), 64 * 1024).await.unwrap();
                let body: serde_json::Value = serde_json::from_slice(&bytes).unwrap();
                let message = body["message"].as_str().expect("message");
                let segments: Vec<ProseSegment> =
                    serde_json::from_value(body["segments"].clone()).expect("segments");
                assert_eq!(
                    Prose::from_segments(segments.clone()).plain(),
                    message,
                    "applied={applied} refusal={}",
                    prose.plain()
                );
                assert!(
                    segments
                        .iter()
                        .any(|seg| matches!(seg, ProseSegment::Name { name, .. } if name == "p1")),
                    "name chip kept for applied={applied}: {segments:?}"
                );
            }
        }
    }

    /// A part dux may or may not have changed is named in plain English for
    /// each of an agent's parts.
    #[test]
    fn a_part_dux_may_have_changed_is_named_in_plain_english() {
        let why = "The engine stopped answering.";
        for (changed, asked, expected) in [
            (
                "the provider",
                "the name",
                "dux changed the provider and that stays changed; it is not known whether it \
                 changed the name. What stopped it: The engine stopped answering.",
            ),
            (
                "the name",
                "the provider",
                "dux changed the name and that stays changed; it is not known whether it changed \
                 the provider. What stopped it: The engine stopped answering.",
            ),
            (
                "the name",
                "whether it reopens when dux starts",
                "dux changed the name and that stays changed; it is not known whether it now \
                 reopens when dux starts. What stopped it: The engine stopped answering.",
            ),
        ] {
            assert_eq!(
                super::maybe_applied(&[changed], &[asked], why),
                expected,
                "{asked}"
            );
        }
    }

    /// A stop before any field changed names the fields never tried, and two
    /// clauses are separated by a full stop.
    #[test]
    fn a_stop_before_anything_names_the_fields_not_tried() {
        assert_eq!(
            super::partly_applied(
                &[],
                &["the name", "the provider"],
                "Another device drives it."
            ),
            "Another device drives it. Not attempted: the provider."
        );
        assert_eq!(
            super::maybe_applied(
                &[],
                &["the name", "the provider"],
                "The engine stopped answering."
            ),
            "The engine stopped answering. Not attempted: the provider."
        );
        assert_eq!(
            super::partly_applied(&["the name"], &["the provider"], "Another device drives it"),
            "Only part of this request was applied. dux changed the name and that stays \
             changed; it did not change the provider. What stopped it: Another device drives \
             it."
        );
        assert_eq!(
            super::partly_applied(
                &[],
                &[
                    "the name",
                    "whether it reopens when dux starts",
                    "the provider"
                ],
                "Another device drives it."
            ),
            "Another device drives it. Not attempted: whether it reopens when dux starts and the \
             provider."
        );
        assert_eq!(
            super::maybe_applied(
                &[],
                &[
                    "the name",
                    "whether it reopens when dux starts",
                    "the provider"
                ],
                "The engine stopped answering."
            ),
            "The engine stopped answering. Not attempted: whether it reopens when dux starts and \
             the provider."
        );
    }

    /// A sidebar order sent against a list that already changed is refused as
    /// `409 changed`.
    #[tokio::test]
    async fn a_sidebar_order_refuses_a_stale_list_as_changed() {
        let (_tmp, app) = router_no_auth();
        let order = |expected_sort: &str| {
            serde_json::json!({
                "expected_session_ids": [],
                "expected_terminal_ids": [],
                "expected_sort": expected_sort,
                "session_ids": [],
                "terminal_ids": [],
                "placements": [],
                "sort": "manual",
            })
        };
        let post = |body: serde_json::Value| {
            Request::builder()
                .method("POST")
                .uri("/api/v1/sidebar/order")
                .header("content-type", "application/json")
                .body(axum::body::Body::from(body.to_string()))
                .unwrap()
        };

        let resp = app.clone().oneshot(post(order("active"))).await.unwrap();
        assert_eq!(resp.status(), StatusCode::OK);
        let _ = to_bytes(resp.into_body(), usize::MAX).await.unwrap();

        let resp = app.oneshot(post(order("active"))).await.unwrap();
        assert_eq!(resp.status(), StatusCode::CONFLICT);
        let body = to_bytes(resp.into_body(), usize::MAX).await.unwrap();
        let body: serde_json::Value = serde_json::from_slice(&body).unwrap();
        assert_eq!(body["error"], "changed", "{body}");
    }

    #[tokio::test]
    async fn a_command_line_sidebar_order_refuses_a_stale_list_as_changed() {
        let (_tmp, app) = router_no_auth();
        let post = |expected_sort: &str| {
            let body = serde_json::json!({
                "expected_session_ids": [],
                "expected_terminal_ids": [],
                "expected_sort": expected_sort,
                "session_ids": [],
                "terminal_ids": [],
                "placements": [],
                "sort": "manual",
            });
            Request::builder()
                .method("POST")
                .uri("/api/v1/sidebar/order?operation=1")
                .header("content-type", "application/json")
                .body(axum::body::Body::from(body.to_string()))
                .unwrap()
        };

        let resp = app.clone().oneshot(post("active")).await.unwrap();
        assert_eq!(resp.status(), StatusCode::ACCEPTED);
        let _ = to_bytes(resp.into_body(), usize::MAX).await.unwrap();

        let resp = app.oneshot(post("active")).await.unwrap();
        assert_eq!(resp.status(), StatusCode::CONFLICT);
        let body = to_bytes(resp.into_body(), usize::MAX).await.unwrap();
        let body: serde_json::Value = serde_json::from_slice(&body).unwrap();
        assert_eq!(body["error"], "changed", "{body}");
    }

    #[tokio::test]
    async fn a_command_line_sidebar_order_refuses_a_stale_agent_or_terminal_list_as_changed() {
        let (_tmp, app) = router_no_auth();
        let sort = {
            let resp = app
                .clone()
                .oneshot(
                    Request::builder()
                        .uri("/api/v1/bootstrap")
                        .body(axum::body::Body::empty())
                        .unwrap(),
                )
                .await
                .unwrap();
            let body = to_bytes(resp.into_body(), usize::MAX).await.unwrap();
            let body: serde_json::Value = serde_json::from_slice(&body).unwrap();
            body["agent_sort"].clone()
        };
        for (sessions, terminals) in [(vec!["gone"], vec![]), (vec![], vec!["gone"])] {
            let body = serde_json::json!({
                "expected_session_ids": sessions,
                "expected_terminal_ids": terminals,
                "expected_sort": sort,
                "session_ids": sessions,
                "terminal_ids": terminals,
                "placements": [],
                "sort": "manual",
            });
            let request = Request::builder()
                .method("POST")
                .uri("/api/v1/sidebar/order?operation=1")
                .header("content-type", "application/json")
                .body(axum::body::Body::from(body.to_string()))
                .unwrap();
            let resp = app.clone().oneshot(request).await.unwrap();
            assert_eq!(resp.status(), StatusCode::CONFLICT);
            let body = to_bytes(resp.into_body(), usize::MAX).await.unwrap();
            let body: serde_json::Value = serde_json::from_slice(&body).unwrap();
            assert_eq!(body["error"], "changed", "{body}");
        }
    }

    #[tokio::test]
    async fn rerun_startup_command_404_for_unknown_session() {
        let (_tmp, app) = router_no_auth();
        let resp = app
            .oneshot(
                Request::builder()
                    .method("POST")
                    .uri("/api/v1/sessions/ghost/rerun-startup-command")
                    .body(axum::body::Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(resp.status(), StatusCode::NOT_FOUND);
        let _ = to_bytes(resp.into_body(), usize::MAX).await.unwrap();
    }

    /// Followed, a recreate of an agent dux does not know answers as a followed
    /// rerun does: the same status and the same body.
    #[tokio::test]
    async fn a_followed_recreate_of_an_unknown_agent_answers_as_a_followed_rerun() {
        let (_tmp, app) = router_no_auth();
        let mut answers = Vec::new();
        for action in ["rerun-startup-command", "recreate-working-copy"] {
            let resp = app
                .clone()
                .oneshot(
                    Request::builder()
                        .method("POST")
                        .uri(format!("/api/v1/sessions/ghost/{action}?operation=1"))
                        .body(axum::body::Body::empty())
                        .unwrap(),
                )
                .await
                .unwrap();
            let status = resp.status();
            let body = to_bytes(resp.into_body(), usize::MAX).await.unwrap();
            answers.push((status, String::from_utf8_lossy(&body).into_owned()));
        }
        assert_eq!(answers[0].0, StatusCode::NOT_FOUND, "{answers:?}");
        assert_eq!(answers[1], answers[0]);
    }

    /// With the engine not answering, the look answers as the recreate route does.
    #[tokio::test]
    async fn the_look_answers_engine_unavailable_when_the_engine_is_gone() {
        let tmp = dux_core::test_scratch::ScratchDir::new();
        let handle = crate::test_support::test_engine_handle(&tmp);
        let router = crate::server::router(handle.clone());
        handle.shutdown().await;
        let resp = router
            .oneshot(
                Request::builder()
                    .uri("/api/v1/sessions/s1/working-copy")
                    .body(axum::body::Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(resp.status(), StatusCode::SERVICE_UNAVAILABLE);
    }

    /// The engine answers the look but cannot record what it found: the answer is
    /// the engine's refusal, not a 200 that reads as a poll which changed nothing.
    #[tokio::test]
    async fn the_look_answers_the_refusal_when_the_engine_cannot_record_it() {
        use dux_core::storage::SessionStore;

        let tmp = dux_core::test_scratch::ScratchDir::new();
        let root = tmp.path().to_path_buf();
        std::fs::create_dir_all(root.join("worktrees")).unwrap();
        {
            let store = SessionStore::open(&root.join("sessions.sqlite3")).unwrap();
            let mut agent = crate::test_support::sample_agent("s1");
            if let dux_core::model::AgentWorkspace::Managed(managed) = &mut agent.workspace {
                managed.worktree_path = root.join("s1-worktree").to_string_lossy().into_owned();
            }
            store.create_session(&agent).unwrap();
        }
        let mut engine = crate::test_support::unstarted_test_engine(&root);
        // The boot probe runs on its own thread: the folder is made only once the
        // engine has recorded the probe's verdict that it is missing.
        loop {
            let event = engine
                .worker_rx
                .recv_timeout(std::time::Duration::from_secs(30))
                .expect("the boot probe answers");
            let probed = matches!(
                &event,
                dux_core::worker::WorkerEvent::FolderRepoStatusReady {
                    session_id,
                    probe: Some(_),
                    ..
                } if session_id == "s1"
            );
            let _ = engine.process_worker_event(event);
            if probed {
                break;
            }
        }
        assert_eq!(
            engine.folder_repo_status("s1"),
            dux_core::git::FolderRepoStatus::Missing
        );
        let handle = crate::test_support::spawn_test_engine(engine, &tmp);
        // The engine looked at a missing folder at boot, so a folder it now finds
        // is a verdict it has not recorded yet.
        std::fs::create_dir_all(root.join("s1-worktree")).unwrap();
        let handle = crate::engine_actor::passing_through(handle, |request| match request {
            crate::engine_actor::EngineRequest::RecordManagedWorktreeStatus(..) => {
                crate::engine_actor::Pass::Drop
            }
            _ => crate::engine_actor::Pass::Forward,
        });
        let router = crate::server::router(handle);

        let resp = router
            .oneshot(
                Request::builder()
                    .uri("/api/v1/sessions/s1/working-copy")
                    .body(axum::body::Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();

        assert_eq!(resp.status(), StatusCode::SERVICE_UNAVAILABLE);
        assert_eq!(
            header_str(resp.headers(), dux_core::answer::REASON_HEADER),
            Some("no-answer")
        );
        let body: serde_json::Value =
            serde_json::from_slice(&to_bytes(resp.into_body(), usize::MAX).await.unwrap()).unwrap();
        assert_eq!(
            body["message"],
            crate::answer::NO_ANSWER_TO_QUESTION_SENTENCE
        );
    }

    #[tokio::test]
    async fn kill_session_404_for_unknown_session() {
        let (_tmp, app) = router_no_auth();
        let resp = app
            .oneshot(
                Request::builder()
                    .method("POST")
                    .uri("/api/v1/sessions/ghost/kill")
                    .body(axum::body::Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(resp.status(), StatusCode::NOT_FOUND);
        let _ = to_bytes(resp.into_body(), usize::MAX).await.unwrap();
    }

    /// A delete body of the wrong shape says what to send, in dux's own words:
    /// no Rust type name and no byte offset reach the person.
    #[tokio::test]
    async fn a_delete_body_of_the_wrong_shape_says_what_to_send() {
        use axum::body::Body;
        let (_tmp, app) = crate::test_support::router_no_auth();
        let resp = app
            .oneshot(
                Request::builder()
                    .method("DELETE")
                    .uri("/api/v1/sessions/s1")
                    .header("content-type", "application/json")
                    .body(Body::from(r#"{"branches":5}"#))
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(resp.status(), StatusCode::BAD_REQUEST);
        assert_eq!(
            header_str(resp.headers(), dux_core::answer::REASON_HEADER),
            Some("invalid")
        );
        let body: serde_json::Value =
            serde_json::from_slice(&to_bytes(resp.into_body(), usize::MAX).await.unwrap()).unwrap();
        assert_eq!(
            body["message"],
            "The agent was not deleted: the request body is not valid. Send the delete dialog's \
             branch answers as \"branches\", or omit the body."
        );
    }

    /// Send `request` and read its status, its `x-dux-operation` and its body
    /// as JSON.
    async fn answer_of(
        app: &axum::Router,
        request: Request<axum::body::Body>,
    ) -> (StatusCode, Option<String>, serde_json::Value) {
        let resp = app.clone().oneshot(request).await.unwrap();
        let status = resp.status();
        let operation = resp
            .headers()
            .get(dux_core::client::stated::OPERATION_HEADER)
            .map(|value| value.to_str().unwrap().to_string());
        let bytes = to_bytes(resp.into_body(), usize::MAX).await.unwrap();
        let body = serde_json::from_slice(&bytes)
            .unwrap_or_else(|_| String::from_utf8_lossy(&bytes).into());
        (status, operation, body)
    }

    /// A stop of an agent whose tab is still shutting down, and a rerun of its
    /// startup command, answer `202` with the record that follows the work
    /// still running, though the client did not ask to follow it.
    #[tokio::test]
    async fn a_stop_or_rerun_still_running_answers_its_record() {
        fn running_agent(engine: &mut dux_core::engine::Engine, dir: &std::path::Path) {
            // The working copy a startup command reruns in is a repository's top level.
            let made = dux_core::test_git::fixture_git()
                .args(["init", "-q"])
                .arg(dir)
                .output()
                .unwrap();
            assert!(made.status.success(), "{made:?}");
            let running = dux_core::pty::PtyClient::spawn(
                "/bin/sh",
                &["-c".to_string(), "trap '' TERM; sleep 30".to_string()],
                dir,
                24,
                80,
                100,
            )
            .expect("spawn the running tab");
            engine
                .providers
                .insert(dux_core::ids::TabId::new("s1-slot"), running);
            // The tab ignores the stop signal; the test's own shutdown must not
            // wait out the default grace for it.
            engine.config.server.shutdown_timeout_seconds = 1;
            engine.projects.push(dux_core::model::Project {
                id: "p1".to_string(),
                name: "p1".to_string(),
                path: dir.to_string_lossy().into_owned(),
                explicit_default_provider: None,
                default_provider: dux_core::model::ProviderKind::new("claude"),
                leading_branch: Some("main".to_string()),
                auto_reopen_agents: None,
                startup_command: Some(format!(
                    "until [ -e '{}' ]; do sleep 0.05; done",
                    dir.join("startup-gate").display()
                )),
                env: std::collections::BTreeMap::default(),
                current_branch: "main".to_string(),
                branch_status: dux_core::model::ProjectBranchStatus::Leading,
                path_missing: false,
                created_at: None,
            });
        }
        for (uri, kind) in [
            ("/api/v1/sessions/s1/kill", "agent.stop"),
            (
                "/api/v1/sessions/s1/rerun-startup-command",
                "agent.startup_rerun",
            ),
        ] {
            let (tmp, app) = router_with_seeded_session_prepared("s1", running_agent);
            let (status, operation, record) = answer_of(
                &app,
                Request::post(uri).body(axum::body::Body::empty()).unwrap(),
            )
            .await;
            assert_eq!(status, StatusCode::ACCEPTED, "{uri}: {record}");
            assert_eq!(record["kind"], kind, "{uri}: {record}");
            assert_eq!(record["state"], "running", "{uri}: {record}");
            assert_eq!(operation.as_deref(), record["id"].as_str(), "{uri}");
            if kind == "agent.startup_rerun" {
                // Let the startup command end and wait for the log it writes
                // last, so its worker is done before the removal.
                std::fs::write(tmp.path().join("startup-gate"), "").unwrap();
                let logs = tmp.path().join("startup-command-logs/p1/s1");
                let finished = || {
                    std::fs::read_dir(&logs).is_ok_and(|entries| {
                        entries.flatten().any(|entry| {
                            std::fs::read_to_string(entry.path())
                                .is_ok_and(|log| log.contains("exit_code ="))
                        })
                    })
                };
                let deadline = std::time::Instant::now() + std::time::Duration::from_secs(20);
                while !finished() {
                    assert!(
                        std::time::Instant::now() < deadline,
                        "the startup command never wrote its log"
                    );
                    tokio::time::sleep(std::time::Duration::from_millis(25)).await;
                }
            }
            drop(tmp);
        }
    }

    /// A body or a query no route of an agent, its tabs, its terminals or its
    /// pull requests can read is answered 400 `invalid` in the envelope.
    #[tokio::test]
    async fn every_action_answers_a_request_it_cannot_read_as_invalid() {
        let (_tmp, app) = router_with_seeded_session("s1");
        let pr = "/api/v1/sessions/s1/pull-requests";
        let posts = [
            "/api/v1/sessions/s1/reconnect".to_string(),
            "/api/v1/sessions/s1/kill".to_string(),
            "/api/v1/sessions/s1/recreate-working-copy".to_string(),
            format!("{pr}/detach"),
            format!("{pr}/hide"),
            format!("{pr}/show"),
            format!("{pr}/move"),
            "/api/v1/sessions/reorder-global".to_string(),
            "/api/v1/sidebar/order".to_string(),
            "/api/v1/sessions/s1/tabs/reorder".to_string(),
            "/api/v1/terminals/reorder".to_string(),
            "/api/v1/terminals/place".to_string(),
        ];
        let puts = [
            format!("{pr}/sort"),
            format!("{pr}/order"),
            "/api/v1/sessions/s1/focused-tab".to_string(),
        ];
        let mut requests: Vec<(&str, String, &str)> = Vec::new();
        requests.extend(posts.iter().map(|uri| ("POST", uri.clone(), "{")));
        requests.extend(puts.iter().map(|uri| ("PUT", uri.clone(), "{")));
        requests.push(("PATCH", "/api/v1/sessions/s1".to_string(), "{"));
        requests.push((
            "PATCH",
            "/api/v1/sessions/s1?operation=yes".to_string(),
            "{}",
        ));
        for uri in [
            "/api/v1/sessions/s1/kill?operation=yes",
            "/api/v1/sessions/s1/reconnect?force_connected=1&force_connected=2",
            "/api/v1/sessions/s1/rerun-startup-command?operation=yes",
            "/api/v1/sessions/s1/git/push?operation=yes",
            "/api/v1/sessions/s1/git/pull?operation=yes",
            "/api/v1/sessions/s1/tabs/s1-slot/start?operation=yes",
            "/api/v1/sessions/s1/terminals?operation=yes",
            "/api/v1/terminals?operation=yes",
        ] {
            requests.push(("POST", uri.to_string(), ""));
        }
        for (method, uri, body) in requests {
            let mut request = Request::builder().method(method).uri(&uri);
            if !body.is_empty() {
                request = request.header("content-type", "application/json");
            }
            let resp = app
                .clone()
                .oneshot(
                    request
                        .body(axum::body::Body::from(body.to_string()))
                        .unwrap(),
                )
                .await
                .unwrap();
            let status = resp.status();
            let reason = resp
                .headers()
                .get(dux_core::answer::REASON_HEADER)
                .map(|value| value.to_str().unwrap().to_string());
            let bytes = to_bytes(resp.into_body(), usize::MAX).await.unwrap();
            let text = String::from_utf8_lossy(&bytes);
            assert_eq!(
                (status, reason.as_deref()),
                (StatusCode::BAD_REQUEST, Some("invalid")),
                "{method} {uri}: {text}"
            );
            assert!(
                text.contains(r#""error":"invalid""#),
                "{method} {uri}: {text}"
            );
        }
    }

    /// A reorder of every agent the session database cannot save is dux's own
    /// failure, answered 500 with its sentence.
    #[tokio::test]
    async fn a_global_reorder_the_store_cannot_save_is_dux_failure() {
        let (_tmp, app) = router_with_seeded_session_prepared("s1", |engine, _| {
            let mut second = crate::test_support::sample_agent("s2");
            second.workspace = engine.sessions[0].workspace.clone();
            engine.session_store.create_session(&second).unwrap();
            engine.sessions.push(second);
            rusqlite::Connection::open(&engine.paths.sessions_db_path)
                .unwrap()
                .execute("DROP TABLE agent_sessions", [])
                .unwrap();
        });
        let (status, _, body) = answer_of(
            &app,
            Request::post("/api/v1/sessions/reorder-global")
                .header("content-type", "application/json")
                .body(axum::body::Body::from(
                    serde_json::json!({ "session_ids": ["s2", "s1"] }).to_string(),
                ))
                .unwrap(),
        )
        .await;
        assert_eq!(status, StatusCode::INTERNAL_SERVER_ERROR, "{body}");
        assert_eq!(body["error"], "failed", "{body}");
    }

    /// A global reorder answers a malformed order as invalid and one that names
    /// another list as changed.
    #[tokio::test]
    async fn a_global_reorder_tells_a_malformed_order_from_a_changed_list() {
        let (_tmp, app) = router_with_seeded_session_prepared("s1", |engine, _| {
            let mut second = crate::test_support::sample_agent("s2");
            second.workspace = engine.sessions[0].workspace.clone();
            engine.session_store.create_session(&second).unwrap();
            engine.sessions.push(second);
        });
        let url = "/api/v1/sessions/reorder-global";
        for (ids, said) in [(vec!["s1", "s1"], "duplicate ids"), (Vec::new(), "got 0")] {
            let resp = send_json(
                &app,
                "POST",
                url,
                Some(serde_json::json!({ "session_ids": ids })),
            )
            .await;
            assert_eq!(resp.status(), StatusCode::BAD_REQUEST, "{ids:?}");
            assert_eq!(
                resp.headers()[dux_core::answer::REASON_HEADER],
                "invalid",
                "{ids:?}"
            );
            assert!(
                !resp
                    .headers()
                    .contains_key(dux_core::answer::SUBJECT_HEADER),
                "{ids:?}"
            );
            let bytes = to_bytes(resp.into_body(), usize::MAX).await.unwrap();
            let body: serde_json::Value = serde_json::from_slice(&bytes).unwrap();
            assert_eq!(body["error"], "invalid", "{body}");
            let message = body["message"].as_str().expect("a sentence");
            assert!(message.contains(said), "{body}");
        }

        let resp = send_json(
            &app,
            "POST",
            url,
            Some(serde_json::json!({ "session_ids": ["s1"] })),
        )
        .await;
        assert_eq!(resp.status(), StatusCode::CONFLICT);
        assert_eq!(resp.headers()[dux_core::answer::REASON_HEADER], "changed");
        assert_eq!(resp.headers()[dux_core::answer::SUBJECT_HEADER], "list");
        let bytes = to_bytes(resp.into_body(), usize::MAX).await.unwrap();
        let body: serde_json::Value = serde_json::from_slice(&bytes).unwrap();
        assert_eq!(body["error"], "changed", "{body}");
        assert!(
            body["message"]
                .as_str()
                .is_some_and(|message| message.contains("agents changed")),
            "{body}"
        );
    }

    /// A tab order the session database cannot save is dux's own failure,
    /// answered 500 with a sentence saying nothing moved.
    #[tokio::test]
    async fn a_tab_order_the_store_cannot_save_is_dux_failure() {
        let (_tmp, app) = router_with_seeded_session_prepared("s1", |engine, _| {
            let tab = dux_core::model::AgentTab {
                id: "t2".to_string(),
                session_id: "s1".to_string(),
                provider: dux_core::model::ProviderKind::new("claude"),
                sort_order: 1,
                created_at: chrono::Utc::now(),
            };
            engine.session_store.insert_agent_tab(&tab).unwrap();
            engine
                .agent_tabs
                .insert(dux_core::ids::TabId::new("t2".to_string()), tab);
            rusqlite::Connection::open(&engine.paths.sessions_db_path)
                .unwrap()
                .execute("DROP TABLE agent_tabs", [])
                .unwrap();
        });
        let resp = send_json(
            &app,
            "POST",
            "/api/v1/sessions/s1/tabs/reorder",
            Some(serde_json::json!({ "tab_ids": ["t2", "s1-slot"] })),
        )
        .await;
        assert_eq!(resp.status(), StatusCode::INTERNAL_SERVER_ERROR);
        assert_eq!(resp.headers()[dux_core::answer::REASON_HEADER], "failed");
        let bytes = to_bytes(resp.into_body(), usize::MAX).await.unwrap();
        let body: serde_json::Value = serde_json::from_slice(&bytes).unwrap();
        assert_eq!(body["error"], "failed", "{body}");
        assert!(
            body["message"].as_str().is_some_and(|message| {
                message.starts_with("dux could not save the new order of the agent's tabs")
                    && message.ends_with("Try again.")
            }),
            "{body}"
        );
    }

    /// A tab order the store refuses because its own records disagree about the
    /// agent's tabs says so, and does not tell the user to send it again.
    #[tokio::test]
    async fn a_tab_order_the_store_disagrees_with_says_so() {
        let (_tmp, app) = router_with_seeded_session_prepared("s1", |engine, _| {
            let tab = dux_core::model::AgentTab {
                id: "t2".to_string(),
                session_id: "s1".to_string(),
                provider: dux_core::model::ProviderKind::new("claude"),
                sort_order: 1,
                created_at: chrono::Utc::now(),
            };
            engine.session_store.insert_agent_tab(&tab).unwrap();
            engine
                .agent_tabs
                .insert(dux_core::ids::TabId::new("t2".to_string()), tab);
            rusqlite::Connection::open(&engine.paths.sessions_db_path)
                .unwrap()
                .execute("delete from agent_tabs where id = 't2'", [])
                .unwrap();
        });
        let resp = send_json(
            &app,
            "POST",
            "/api/v1/sessions/s1/tabs/reorder",
            Some(serde_json::json!({ "tab_ids": ["t2", "s1-slot"] })),
        )
        .await;
        assert_eq!(resp.status(), StatusCode::INTERNAL_SERVER_ERROR);
        assert_eq!(resp.headers()[dux_core::answer::REASON_HEADER], "failed");
        let bytes = to_bytes(resp.into_body(), usize::MAX).await.unwrap();
        let body: serde_json::Value = serde_json::from_slice(&bytes).unwrap();
        assert_eq!(body["error"], "failed", "{body}");
        let message = body["message"].as_str().expect("a sentence");
        assert!(message.contains("records disagree"), "{body}");
        assert!(
            message.contains("Restart dux so it reads the agent's tabs again."),
            "{body}"
        );
        assert!(!message.contains("Try again."), "{body}");
    }

    /// The router over an engine where a followed stop holds `s1`, a followed
    /// delete holds `ghost` (already off the list), and a phone that drove
    /// `s2` lost its connection while looking at its tab.
    fn held_and_attached_agents_app(tmp: &dux_core::test_scratch::ScratchDir) -> axum::Router {
        use dux_core::attachments::{ConnectionFacts, Surface, Target, TargetKind};
        use dux_core::engine::InFlightKey;
        use dux_core::operations::{Hold, OperationKind};

        let mut engine = crate::test_support::unstarted_test_engine(tmp.path());
        engine
            .sessions
            .push(crate::test_support::sample_agent("s1"));
        engine
            .sessions
            .push(crate::test_support::sample_agent("s2"));
        for (record, agent, kind) in [
            ("op-h", "s1", OperationKind::AgentStop),
            ("op-g", "ghost", OperationKind::AgentDelete),
        ] {
            engine.open_operation(record, kind);
            engine
                .operations
                .admit(
                    Some(record),
                    &[],
                    &[Hold::exclusive(InFlightKey::Agent(agent.to_string()))],
                )
                .unwrap();
        }
        engine.attachments.register(
            "e-phone",
            ConnectionFacts {
                surface: Surface::Browser,
                device: Some("Firefox-on-a-phone".to_string()),
                address: Some("10.1.2.3".parse().unwrap()),
                verified: false,
                events: true,
                browser: None,
            },
            None,
        );
        engine.attachments.lose_a_driver(
            "e-phone",
            Target {
                kind: TargetKind::Tab,
                id: "s2-slot".to_string(),
                agent: Some("s2".to_string()),
            },
            std::time::Instant::now(),
            std::time::Duration::from_secs(300),
        );
        let handle = crate::test_support::spawn_test_engine(engine, tmp);
        crate::server::router(handle)
    }

    /// A delete the engine declines for good (removing a folder the person
    /// chose) is a 422 refusal, and one that cannot run until a tab finishes
    /// launching is a 409 in the way, with or without a followed record.
    #[tokio::test]
    async fn a_declined_delete_is_refused_or_in_the_way_as_the_engine_said() {
        let tmp = dux_core::test_scratch::ScratchDir::new();
        let mut engine = crate::test_support::unstarted_test_engine(tmp.path());
        let mut chosen = crate::test_support::sample_agent("s1");
        chosen.workspace = dux_core::model::AgentWorkspace::Folder(
            dux_core::model::FolderWorkspace::chosen(tmp.path().to_string_lossy().into_owned()),
        );
        engine.sessions.push(chosen);
        engine
            .sessions
            .push(crate::test_support::sample_agent("s2"));
        engine.mark_in_flight(dux_core::engine::InFlightKey::AgentLaunch(
            dux_core::ids::TabId::new("s2-slot"),
        ));
        let handle = crate::test_support::spawn_test_engine(engine, &tmp);
        let app = crate::server::router(handle);
        assert_each_answers(
            &app,
            &[
                (
                    "DELETE",
                    "/api/v1/sessions/s1?delete_folder=true",
                    "",
                    StatusCode::UNPROCESSABLE_ENTITY,
                    r#""error":"refused""#,
                ),
                (
                    "DELETE",
                    "/api/v1/sessions/s1?delete_folder=true&operation=1",
                    "",
                    StatusCode::UNPROCESSABLE_ENTITY,
                    r#""error":"refused""#,
                ),
                (
                    "DELETE",
                    "/api/v1/sessions/s2",
                    "",
                    StatusCode::CONFLICT,
                    r#""error":"in-the-way""#,
                ),
                (
                    "DELETE",
                    "/api/v1/sessions/s2?operation=1",
                    "",
                    StatusCode::CONFLICT,
                    r#""error":"in-the-way""#,
                ),
            ],
        )
        .await;
    }

    /// Send each `(method, uri, body)` and assert its status and that its body
    /// contains the text given.
    async fn assert_each_answers(
        app: &axum::Router,
        cases: &[(&str, &str, &str, StatusCode, &str)],
    ) {
        for &(method, uri, body, status, says) in cases {
            let mut request = Request::builder().method(method).uri(uri);
            if !body.is_empty() {
                request = request.header("content-type", "application/json");
            }
            let resp = app
                .clone()
                .oneshot(
                    request
                        .body(axum::body::Body::from(body.to_string()))
                        .unwrap(),
                )
                .await
                .unwrap();
            let got = resp.status();
            let bytes = to_bytes(resp.into_body(), usize::MAX).await.unwrap();
            let text = String::from_utf8_lossy(&bytes);
            assert_eq!(got, status, "{method} {uri}: {text}");
            assert!(text.contains(says), "{method} {uri}: {text}");
        }
    }

    /// While a followed change holds an agent, every other change to it, or
    /// to a tab or a terminal inside it, is a 409 naming that operation, and
    /// so is a change to an agent a delete has already taken off the list,
    /// rather than the 404 of an agent that never existed.
    #[tokio::test]
    async fn a_change_to_an_agent_another_change_holds_is_a_409_naming_it() {
        let tmp = dux_core::test_scratch::ScratchDir::new();
        let app = held_and_attached_agents_app(&tmp);
        assert_each_answers(
            &app,
            &[
                (
                    "DELETE",
                    "/api/v1/sessions/s1",
                    "",
                    StatusCode::CONFLICT,
                    "op-h",
                ),
                (
                    "DELETE",
                    "/api/v1/sessions/s1?operation=1",
                    "",
                    StatusCode::CONFLICT,
                    "op-h",
                ),
                (
                    "POST",
                    "/api/v1/sessions/s1/kill",
                    "",
                    StatusCode::CONFLICT,
                    "op-h",
                ),
                (
                    "POST",
                    "/api/v1/sessions/s1/reconnect",
                    "",
                    StatusCode::CONFLICT,
                    "op-h",
                ),
                (
                    "POST",
                    "/api/v1/sessions/s1/tabs",
                    "",
                    StatusCode::CONFLICT,
                    "op-h",
                ),
                (
                    "POST",
                    "/api/v1/sessions/s1/tabs/s1-slot/start",
                    "",
                    StatusCode::CONFLICT,
                    "op-h",
                ),
                (
                    "POST",
                    "/api/v1/sessions/s1/terminals?operation=1",
                    "",
                    StatusCode::CONFLICT,
                    "op-h",
                ),
                (
                    "DELETE",
                    "/api/v1/sessions/ghost",
                    "",
                    StatusCode::CONFLICT,
                    "op-g",
                ),
            ],
        )
        .await;
    }

    /// A change that would end a terminal somebody else is in the way of is a
    /// 409 listing who (a request with no connection of its own exempts
    /// nobody), and goes ahead only with `force_connected=true`.
    #[tokio::test]
    async fn a_change_that_would_end_an_attached_terminal_is_a_409_listing_who() {
        let tmp = dux_core::test_scratch::ScratchDir::new();
        let app = held_and_attached_agents_app(&tmp);
        assert_each_answers(
            &app,
            &[
                (
                    "DELETE",
                    "/api/v1/sessions/s2",
                    "",
                    StatusCode::CONFLICT,
                    r#""error":"attached""#,
                ),
                (
                    "DELETE",
                    "/api/v1/sessions/s2?operation=1",
                    "",
                    StatusCode::CONFLICT,
                    r#""address":"10.1.2.3""#,
                ),
                (
                    "POST",
                    "/api/v1/sessions/s2/kill",
                    "",
                    StatusCode::CONFLICT,
                    r#""device":"Firefox-on-a-phone""#,
                ),
                (
                    "POST",
                    "/api/v1/sessions/s2/reconnect",
                    r#"{"force":true}"#,
                    StatusCode::CONFLICT,
                    r#""id":"s2-slot""#,
                ),
                (
                    "DELETE",
                    "/api/v1/sessions/s2/tabs/s2-slot",
                    "",
                    StatusCode::CONFLICT,
                    r#""error":"attached""#,
                ),
                // Going ahead over only blockers somebody was shown: anybody else
                // in the way refuses it again, each with the key to send back.
                (
                    "DELETE",
                    "/api/v1/sessions/s2?force_connected=0123456789abcdef",
                    "",
                    StatusCode::CONFLICT,
                    r#""key":""#,
                ),
                (
                    "DELETE",
                    "/api/v1/sessions/s2?force_connected=true",
                    "",
                    StatusCode::NO_CONTENT,
                    "",
                ),
            ],
        )
        .await;
    }

    /// The recreate route reads `restart_tabs` from an optional body. Ticked, it
    /// stops the running Codex tab, so it is a 409 naming whoever is in the
    /// way of that tab, like any stop. With no body it is false, so a client that
    /// predates the field keeps today's behaviour: nothing is stopped, nothing
    /// is guarded, and the recreate goes ahead.
    #[tokio::test]
    async fn the_recreate_route_guards_a_restart_and_defaults_to_none() {
        use dux_core::attachments::{ConnectionFacts, Surface, Target, TargetKind};

        let tmp = dux_core::test_scratch::ScratchDir::new();
        let mut engine = crate::test_support::unstarted_test_engine(tmp.path());
        let mut agent = crate::test_support::sample_agent("s1");
        agent.provider = dux_core::model::ProviderKind::new("codex");
        // In the test's folder, whose removal waits for the recreate's git.
        let worktree = tmp.path().join("s1-worktree").display().to_string();
        agent
            .workspace
            .as_managed_mut()
            .expect("managed")
            .worktree_path = worktree;
        // Its create recorded the worktree dux made, which a recreate puts back.
        engine
            .session_store
            .create_session(&agent)
            .expect("the agent saved");
        engine.sessions.push(agent);
        engine.projects.push(dux_core::model::Project {
            id: "p1".to_string(),
            name: "p1".to_string(),
            path: tmp.path().join("repo").to_string_lossy().into_owned(),
            explicit_default_provider: None,
            default_provider: dux_core::model::ProviderKind::new("codex"),
            leading_branch: Some("main".to_string()),
            auto_reopen_agents: None,
            startup_command: None,
            env: std::collections::BTreeMap::default(),
            current_branch: "main".to_string(),
            branch_status: dux_core::model::ProjectBranchStatus::Leading,
            path_missing: false,
            created_at: None,
        });
        engine
            .folder_repo_statuses
            .insert("s1".to_string(), dux_core::git::FolderRepoStatus::Missing);
        let running = dux_core::pty::PtyClient::spawn(
            "/bin/sh",
            &["-c".to_string(), "sleep 30".to_string()],
            tmp.path(),
            24,
            80,
            100,
        )
        .expect("spawn the running tab");
        engine
            .providers
            .insert(dux_core::ids::TabId::new("s1-slot"), running);
        engine.attachments.register(
            "e-phone",
            ConnectionFacts {
                surface: Surface::Browser,
                device: Some("Firefox-on-a-phone".to_string()),
                address: Some("10.1.2.3".parse().unwrap()),
                verified: false,
                events: true,
                browser: None,
            },
            None,
        );
        engine.attachments.lose_a_driver(
            "e-phone",
            Target {
                kind: TargetKind::Tab,
                id: "s1-slot".to_string(),
                agent: Some("s1".to_string()),
            },
            std::time::Instant::now(),
            std::time::Duration::from_secs(300),
        );
        let handle = crate::test_support::spawn_test_engine(engine, &tmp);
        let app = crate::server::router(handle);

        for (body, status, says) in [
            (
                r#"{"restart_tabs":true}"#,
                StatusCode::CONFLICT,
                r#""address":"10.1.2.3""#,
            ),
            ("", StatusCode::ACCEPTED, r#""kind":"agent.recreate""#),
        ] {
            let mut request = Request::builder()
                .method("POST")
                .uri("/api/v1/sessions/s1/recreate-working-copy");
            if !body.is_empty() {
                request = request.header("content-type", "application/json");
            }
            let resp = app
                .clone()
                .oneshot(
                    request
                        .body(axum::body::Body::from(body.to_string()))
                        .unwrap(),
                )
                .await
                .unwrap();
            let got = resp.status();
            let bytes = to_bytes(resp.into_body(), usize::MAX).await.unwrap();
            let text = String::from_utf8_lossy(&bytes);
            assert_eq!(got, status, "{body:?}: {text}");
            assert!(text.contains(says), "{body:?}: {text}");
        }
    }

    /// A covered change a client did not ask to follow still opens an
    /// operation record, so whatever it changes is held for as long as it
    /// runs; its answer is the one the route has always given.
    #[tokio::test]
    async fn an_unfollowed_change_keeps_its_answer_and_still_opens_a_record() {
        let tmp = dux_core::test_scratch::ScratchDir::new();
        let mut engine = crate::test_support::unstarted_test_engine(tmp.path());
        engine
            .sessions
            .push(crate::test_support::sample_agent("s1"));
        engine
            .sessions
            .push(crate::test_support::sample_agent("s2"));
        let handle = crate::test_support::spawn_test_engine(engine, &tmp);
        let operations = handle.operations().clone();
        let app = crate::server::router(handle);

        let mut expected_records = 0;
        for (method, uri, body, status, answer) in [
            (
                "DELETE",
                "/api/v1/sessions/s1",
                "",
                StatusCode::NO_CONTENT,
                "",
            ),
            ("POST", "/api/v1/sessions/s2/kill", "", StatusCode::OK, ""),
            (
                "PUT",
                "/api/v1/macros/greet",
                r#"{"text":"hi","surface":"agent"}"#,
                StatusCode::OK,
                "",
            ),
        ] {
            let mut request = Request::builder().method(method).uri(uri);
            if !body.is_empty() {
                request = request.header("content-type", "application/json");
            }
            let resp = app
                .clone()
                .oneshot(
                    request
                        .body(axum::body::Body::from(body.to_string()))
                        .unwrap(),
                )
                .await
                .unwrap();
            assert_eq!(resp.status(), status, "{method} {uri}");
            let bytes = to_bytes(resp.into_body(), usize::MAX).await.unwrap();
            if !answer.is_empty() {
                assert_eq!(String::from_utf8_lossy(&bytes), answer, "{method} {uri}");
            }
            expected_records += 1;
            assert_eq!(
                operations.len(),
                expected_records,
                "{method} {uri} opened a record"
            );
        }
    }

    fn run_git(cwd: &std::path::Path, args: &[&str]) {
        let out = dux_core::test_git::fixture_git()
            .args(args)
            .current_dir(cwd)
            .output()
            .expect("run git");
        assert!(out.status.success(), "git {args:?} failed");
    }

    /// Boot a router whose engine has ONE project pointing at a real git repo
    /// that already has a branch named `existing_branch`. The project is declared
    /// in config.toml so the bootstrap reconciliation adopts it into the engine.
    fn engine_with_project_and_branch(
        existing_branch: &str,
    ) -> (dux_core::test_scratch::ScratchDir, dux_core::engine::Engine) {
        let tmp = dux_core::test_scratch::ScratchDir::new();
        let repo = tmp.path().join("repo");
        std::fs::create_dir_all(&repo).unwrap();
        run_git(&repo, &["init", "-b", "main"]);
        run_git(&repo, &["config", "user.name", "t"]);
        run_git(&repo, &["config", "user.email", "t@t"]);
        run_git(&repo, &["commit", "--allow-empty", "-m", "init"]);
        run_git(&repo, &["branch", existing_branch]);

        let paths = crate::test_support::test_paths(tmp.path());
        std::fs::create_dir_all(&paths.worktrees_root).unwrap();
        std::fs::write(
            &paths.config_path,
            format!(
                "[[projects]]\nid = \"p1\"\npath = \"{}\"\nname = \"Repo\"\n",
                repo.to_string_lossy()
            ),
        )
        .unwrap();
        let engine = crate::test_support::bootstrap_test_engine(&paths).unwrap();
        (tmp, engine)
    }

    fn router_with_project_and_branch(
        existing_branch: &str,
    ) -> (dux_core::test_scratch::ScratchDir, axum::Router, String) {
        let (tmp, engine) = engine_with_project_and_branch(existing_branch);
        let handle = crate::test_support::spawn_test_engine(engine, &tmp);
        (tmp, crate::server::router(handle), "p1".to_string())
    }

    /// Waits until the create `response` answered has finished its work, so no
    /// worker writes into the test's scratch folder after the folder is gone.
    /// A create answered `202 Accepted` is still running; the operation record
    /// it names settles when the worker's result is taken.
    async fn wait_for_create_to_finish(app: &axum::Router, response: axum::response::Response) {
        if response.status() != StatusCode::ACCEPTED {
            return;
        }
        let bytes = to_bytes(response.into_body(), usize::MAX).await.unwrap();
        let accepted: serde_json::Value = serde_json::from_slice(&bytes).unwrap();
        let id = accepted["id"]
            .as_str()
            .expect("the accepted create's operation");
        for _ in 0..10 {
            let record = app
                .clone()
                .oneshot(
                    Request::get(format!("/api/v1/operations/{id}?wait_seconds=2"))
                        .body(axum::body::Body::empty())
                        .unwrap(),
                )
                .await
                .unwrap();
            let record = to_bytes(record.into_body(), usize::MAX).await.unwrap();
            let record: serde_json::Value = serde_json::from_slice(&record).unwrap();
            if record["state"] != "running" {
                return;
            }
        }
        panic!("the create {id} was still running after 20 seconds");
    }

    async fn post_create(app: &axum::Router, body: serde_json::Value) -> axum::response::Response {
        post_create_at(app, "/api/v1/sessions", body).await
    }

    async fn post_create_at(
        app: &axum::Router,
        uri: &str,
        body: serde_json::Value,
    ) -> axum::response::Response {
        app.clone()
            .oneshot(
                Request::builder()
                    .method("POST")
                    .uri(uri)
                    .header("content-type", "application/json")
                    .body(axum::body::Body::from(body.to_string()))
                    .unwrap(),
            )
            .await
            .unwrap()
    }

    /// A create body of an unknown shape, or one that is not JSON, is an
    /// invalid request, said in the envelope.
    #[tokio::test]
    async fn create_rejects_an_unknown_body_shape_as_bad_request() {
        let (_tmp, app) = router_no_auth();
        for sent in [
            serde_json::json!({ "kind": "mystery", "name": "agent" }).to_string(),
            "{not json".to_string(),
        ] {
            let response = app
                .clone()
                .oneshot(
                    Request::post("/api/v1/sessions")
                        .header("content-type", "application/json")
                        .body(axum::body::Body::from(sent.clone()))
                        .unwrap(),
                )
                .await
                .unwrap();
            let status = response.status();
            let reason = response
                .headers()
                .get(dux_core::answer::REASON_HEADER)
                .cloned();
            let body = to_bytes(response.into_body(), usize::MAX).await.unwrap();
            let body: serde_json::Value = serde_json::from_slice(&body)
                .unwrap_or_else(|_| String::from_utf8_lossy(&body).into());
            assert_eq!(
                (status, reason),
                (
                    StatusCode::BAD_REQUEST,
                    Some(axum::http::HeaderValue::from_static("invalid"))
                ),
                "{sent}: {body}"
            );
            assert_eq!(body["error"], "invalid", "{sent}: {body}");
        }
    }

    #[tokio::test]
    async fn create_for_an_unknown_project_is_the_engines_refusal() {
        // The synchronous guard arm: the engine refuses the dispatch outright and
        // its sentence, not a generic one, is what the client is told.
        let (_tmp, app) = router_no_auth();
        let response = post_create(
            &app,
            serde_json::json!({ "kind": "new", "project_id": "nope", "name": "agent" }),
        )
        .await;

        assert_eq!(response.status(), StatusCode::NOT_FOUND);
        assert_eq!(
            response.headers()[dux_core::answer::REASON_HEADER],
            "unknown"
        );
        assert_eq!(
            response.headers()[dux_core::answer::SUBJECT_HEADER],
            "project"
        );
        let body = to_bytes(response.into_body(), usize::MAX).await.unwrap();
        let body: serde_json::Value = serde_json::from_slice(&body).unwrap();
        assert_eq!(
            body["message"], "unknown project: nope",
            "the refusal must carry the engine's message: {body}"
        );
    }

    /// Stopping or recreating an agent the engine does not know answers that
    /// the agent is not there, with the engine's own sentence.
    #[tokio::test]
    async fn kill_and_recreate_of_an_unknown_agent_answer_that_it_is_not_there() {
        let (_tmp, app) = router_no_auth();
        for uri in [
            "/api/v1/sessions/ghost/kill",
            "/api/v1/sessions/ghost/recreate-working-copy",
        ] {
            let response = app
                .clone()
                .oneshot(
                    Request::builder()
                        .method("POST")
                        .uri(uri)
                        .body(axum::body::Body::empty())
                        .unwrap(),
                )
                .await
                .unwrap();
            assert_eq!(response.status(), StatusCode::NOT_FOUND, "{uri}");
            assert_eq!(
                response.headers()[dux_core::answer::REASON_HEADER],
                "unknown",
                "{uri}"
            );
            assert_eq!(
                response.headers()[dux_core::answer::SUBJECT_HEADER],
                "session",
                "{uri}"
            );
            let body = to_bytes(response.into_body(), usize::MAX).await.unwrap();
            let body: serde_json::Value = serde_json::from_slice(&body).unwrap();
            assert_eq!(body["message"], "unknown session: ghost", "{uri}");
        }
    }

    /// A create the engine declines for good (its folder is being removed) is
    /// refused, not answered as something to wait for.
    #[tokio::test]
    async fn a_create_in_a_folder_being_removed_is_refused() {
        let tmp = dux_core::test_scratch::ScratchDir::new();
        let paths = crate::test_support::test_paths(tmp.path());
        std::fs::create_dir_all(&paths.worktrees_root).unwrap();
        let folder = tmp.path().join("going");
        std::fs::create_dir_all(&folder).unwrap();
        let engine = crate::test_support::bootstrap_test_engine(&paths).unwrap();
        let _removal = engine.worktree_ops().announce_removal(&folder);
        let handle = crate::test_support::spawn_test_engine(engine, &tmp);
        let app = crate::server::router(handle);

        let response = post_create(
            &app,
            serde_json::json!({
                "kind": "standalone",
                "folder": folder.to_string_lossy(),
                "name": "mine",
            }),
        )
        .await;

        assert_eq!(response.status(), StatusCode::UNPROCESSABLE_ENTITY);
        assert_eq!(
            response.headers()[dux_core::answer::REASON_HEADER],
            "refused"
        );
        let body = to_bytes(response.into_body(), usize::MAX).await.unwrap();
        let body: serde_json::Value = serde_json::from_slice(&body).unwrap();
        assert!(
            body["message"]
                .as_str()
                .is_some_and(|m| m.starts_with("dux is removing the worktree at ")),
            "{body}"
        );
    }

    /// An agent a running delete already took off the list is in the way of
    /// that delete, named by its record, not unknown.
    #[tokio::test]
    async fn an_agent_a_running_delete_took_off_the_list_is_in_the_way() {
        let tmp = dux_core::test_scratch::ScratchDir::new();
        let paths = crate::test_support::test_paths(tmp.path());
        std::fs::create_dir_all(&paths.worktrees_root).unwrap();
        let engine = crate::test_support::bootstrap_test_engine(&paths).unwrap();
        engine.open_operation(
            "op-delete",
            dux_core::operations::OperationKind::AgentDelete,
        );
        engine
            .operations
            .admit(
                Some("op-delete"),
                &[],
                &[dux_core::operations::Hold::exclusive(
                    dux_core::engine::InFlightKey::Agent("gone".to_string()),
                )],
            )
            .expect("the delete holds the agent");
        let handle = crate::test_support::spawn_test_engine(engine, &tmp);
        let app = crate::server::router(handle);

        let response = app
            .oneshot(
                Request::builder()
                    .method("POST")
                    .uri("/api/v1/sessions/gone/reconnect")
                    .body(axum::body::Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();

        assert_eq!(response.status(), StatusCode::CONFLICT);
        assert_eq!(
            response.headers()[dux_core::answer::REASON_HEADER],
            "in-the-way"
        );
        assert_eq!(
            response.headers()[dux_core::client::stated::OPERATION_HEADER],
            "op-delete"
        );
        let body = to_bytes(response.into_body(), usize::MAX).await.unwrap();
        let body: serde_json::Value = serde_json::from_slice(&body).unwrap();
        assert_eq!(body["error"], "in-the-way", "{body}");
    }

    /// A create in a folder a delete or move holds must wait for it, not be
    /// refused for good.
    #[tokio::test]
    async fn a_create_in_a_folder_a_destructive_edit_holds_is_in_the_way() {
        let tmp = dux_core::test_scratch::ScratchDir::new();
        let paths = crate::test_support::test_paths(tmp.path());
        std::fs::create_dir_all(&paths.worktrees_root).unwrap();
        let folder = tmp.path().join("held");
        std::fs::create_dir_all(&folder).unwrap();
        let engine = crate::test_support::bootstrap_test_engine(&paths).unwrap();
        let _held = engine
            .worktree_ops()
            .claim_for_destructive(&folder)
            .expect("nothing else holds the folder");
        let handle = crate::test_support::spawn_test_engine(engine, &tmp);
        let app = crate::server::router(handle);

        let response = post_create(
            &app,
            serde_json::json!({
                "kind": "standalone",
                "folder": folder.to_string_lossy(),
                "name": "mine",
            }),
        )
        .await;

        assert_eq!(response.status(), StatusCode::CONFLICT);
        assert_eq!(
            response.headers()[dux_core::answer::REASON_HEADER],
            "in-the-way"
        );
        let body = to_bytes(response.into_body(), usize::MAX).await.unwrap();
        let body: serde_json::Value = serde_json::from_slice(&body).unwrap();
        assert!(
            body["message"]
                .as_str()
                .is_some_and(|m| m.contains("Try again once it has finished")),
            "{body}"
        );
    }

    /// An adopt into a project whose removal is running is refused as in the
    /// way, before any worktree listing, as the engine refuses it.
    #[tokio::test]
    async fn an_adopt_into_a_project_being_removed_is_in_the_way_first() {
        let (tmp, engine) = engine_with_project_and_branch("other");
        engine.open_operation("op-rm", dux_core::operations::OperationKind::ProjectRemove);
        engine
            .operations
            .admit(
                Some("op-rm"),
                &[],
                &[dux_core::operations::Hold::exclusive(
                    dux_core::engine::InFlightKey::Project("p1".to_string()),
                )],
            )
            .expect("the removal holds the project");
        let handle = crate::test_support::spawn_test_engine(engine, &tmp);
        let app = crate::server::router(handle);

        let response = post_create(
            &app,
            serde_json::json!({
                "kind": "from_worktree",
                "project_id": "p1",
                "worktree_path": "/nowhere/at/all",
                "name": "adopted",
            }),
        )
        .await;

        assert_eq!(response.status(), StatusCode::CONFLICT);
        assert_eq!(
            response.headers()[dux_core::answer::REASON_HEADER],
            "in-the-way"
        );
        let body = to_bytes(response.into_body(), usize::MAX).await.unwrap();
        let body: serde_json::Value = serde_json::from_slice(&body).unwrap();
        assert!(
            body["message"]
                .as_str()
                .is_some_and(|message| message.contains("op-rm")),
            "{body}"
        );
    }

    /// An adopt of a folder that is no managed worktree is listed in the
    /// route, and refused there with the engine's own sentence as a 422,
    /// followed or not.
    #[tokio::test]
    async fn an_adopt_of_a_folder_that_is_no_managed_worktree_is_refused_at_once() {
        for uri in ["/api/v1/sessions", "/api/v1/sessions?operation=1"] {
            let (_tmp, app, project_id) = router_with_project_and_branch("other");
            let response = post_create_at(
                &app,
                uri,
                serde_json::json!({
                    "kind": "from_worktree",
                    "project_id": project_id,
                    "worktree_path": "/nowhere/at/all",
                    "name": "adopted",
                }),
            )
            .await;
            let status = response.status();
            let reason = response
                .headers()
                .get(dux_core::answer::REASON_HEADER)
                .cloned();
            let body = to_bytes(response.into_body(), usize::MAX).await.unwrap();
            let body: serde_json::Value = serde_json::from_slice(&body)
                .unwrap_or_else(|_| String::from_utf8_lossy(&body).into());
            assert_eq!(
                (status, reason),
                (
                    StatusCode::UNPROCESSABLE_ENTITY,
                    Some(axum::http::HeaderValue::from_static("refused"))
                ),
                "{uri}: {body}"
            );
            assert_eq!(body["error"], "refused", "{uri}: {body}");
            assert!(
                body["message"]
                    .as_str()
                    .unwrap_or_default()
                    .starts_with("Folder \"/nowhere/at/all\" is not a worktree of the repository"),
                "{uri}: {body}"
            );
        }
    }

    /// Two creates sent at once under the same key never both do the work:
    /// the second is told the first is still being taken, or answers what the
    /// first one made.
    #[tokio::test]
    async fn two_creates_at_once_under_one_key_create_once() {
        let (_tmp, app, project_id) = router_with_project_and_branch("other");
        let keyed = || {
            Request::post("/api/v1/sessions")
                .header("content-type", "application/json")
                .header("idempotency-key", "at-once-agent")
                .body(axum::body::Body::from(
                    serde_json::json!({
                        "kind": "new",
                        "project_id": project_id,
                        "name": "twin",
                    })
                    .to_string(),
                ))
                .unwrap()
        };
        let (first, second) =
            tokio::join!(app.clone().oneshot(keyed()), app.clone().oneshot(keyed()));
        let first = first.unwrap();
        let first_status = first.status();
        let first_bytes = to_bytes(first.into_body(), usize::MAX).await.unwrap();
        let first: serde_json::Value = serde_json::from_slice(&first_bytes).unwrap();
        let second = second.unwrap();
        let second_status = second.status();
        let second_reason = second
            .headers()
            .get(dux_core::answer::REASON_HEADER)
            .cloned();
        let second_bytes = to_bytes(second.into_body(), usize::MAX).await.unwrap();
        let second: serde_json::Value = serde_json::from_slice(&second_bytes).unwrap();
        assert!(
            matches!(first_status, StatusCode::CREATED | StatusCode::ACCEPTED),
            "{first_status} {first}"
        );
        let still_taken = second_status == StatusCode::CONFLICT
            && second_reason == Some(axum::http::HeaderValue::from_static("in-the-way"))
            && second["message"]
                .as_str()
                .unwrap_or_default()
                .contains("earlier request with the same idempotency key is still being taken");
        let replayed = matches!(second_status, StatusCode::OK | StatusCode::ACCEPTED)
            && first["id"].as_str().is_some_and(|id| !id.is_empty())
            && second["id"] == first["id"];
        assert!(still_taken || replayed, "{second_status} {second}");
        if first_status == StatusCode::ACCEPTED {
            let id = first["id"].as_str().unwrap();
            for _ in 0..10 {
                let record = app
                    .clone()
                    .oneshot(
                        Request::get(format!("/api/v1/operations/{id}?wait_seconds=2"))
                            .body(axum::body::Body::empty())
                            .unwrap(),
                    )
                    .await
                    .unwrap();
                let record = to_bytes(record.into_body(), usize::MAX).await.unwrap();
                let record: serde_json::Value = serde_json::from_slice(&record).unwrap();
                if record["state"] != "running" {
                    break;
                }
            }
        }
        let listed = app
            .clone()
            .oneshot(
                Request::get("/api/v1/sessions")
                    .body(axum::body::Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        let listed = to_bytes(listed.into_body(), usize::MAX).await.unwrap();
        let listed: serde_json::Value = serde_json::from_slice(&listed).unwrap();
        assert_eq!(listed.as_array().map(Vec::len), Some(1), "{listed}");
    }

    /// An adopt whose check could not list the project's worktrees, because
    /// the project's folder is gone, is dux's failure, not a refusal.
    #[tokio::test]
    async fn an_adopt_whose_worktree_listing_fails_is_dux_failure() {
        let (tmp, app, project_id) = router_with_project_and_branch("other");
        std::fs::remove_dir_all(tmp.path().join("repo")).unwrap();
        let response = post_create(
            &app,
            serde_json::json!({
                "kind": "from_worktree",
                "project_id": project_id,
                "worktree_path": tmp.path().join("repo-wt").to_string_lossy(),
                "name": "adopted",
            }),
        )
        .await;
        let status = response.status();
        let reason = response
            .headers()
            .get(dux_core::answer::REASON_HEADER)
            .cloned();
        let body = to_bytes(response.into_body(), usize::MAX).await.unwrap();
        let body: serde_json::Value =
            serde_json::from_slice(&body).unwrap_or_else(|_| String::from_utf8_lossy(&body).into());
        assert_eq!(
            (status, reason),
            (
                StatusCode::INTERNAL_SERVER_ERROR,
                Some(axum::http::HeaderValue::from_static("failed"))
            ),
            "{body}"
        );
        assert!(
            body["message"]
                .as_str()
                .unwrap_or_default()
                .starts_with("dux could not list this project's worktrees"),
            "{body}"
        );
    }

    /// An unconfirmed create whose name matches an existing branch is
    /// REFUSED with a confirmable 409 carrying the branch info, instead of
    /// silently attaching to that branch's history.
    #[tokio::test]
    async fn create_refuses_unconfirmed_existing_branch_attach() {
        let (_tmp, app, project_id) = router_with_project_and_branch("feature-x");
        let resp = post_create(
            &app,
            serde_json::json!({
                "kind": "new",
                "project_id": project_id,
                "name": "feature-x",
            }),
        )
        .await;
        assert_eq!(resp.status(), StatusCode::CONFLICT);
        let bytes = to_bytes(resp.into_body(), usize::MAX).await.unwrap();
        let json: serde_json::Value = serde_json::from_slice(&bytes).unwrap();
        assert_eq!(json["existing_branch"]["name"], "feature-x");
        assert_eq!(json["existing_branch"]["location"], "local");
    }

    /// A create refused because another create is running keeps its sentence
    /// and status for every caller, and names the operation in the way in its
    /// header whether or not the caller follows it; one that follows it also
    /// reads the operation in the body.
    #[tokio::test]
    async fn a_create_refused_for_another_create_names_its_operation() {
        let (tmp, mut engine) = engine_with_project_and_branch("feature-x");
        engine.mark_in_flight(dux_core::engine::InFlightKey::CreateAgent);
        // An older create-kind record (a pull-request lookup, say) does not own the guard.
        engine.open_operation("op-older", dux_core::operations::OperationKind::AgentCreate);
        engine.open_operation("op-first", dux_core::operations::OperationKind::AgentCreate);
        engine.operations.set_create_guard("op-first");
        let handle = crate::test_support::spawn_test_engine(engine, &tmp);
        let app = crate::server::router(handle);
        let body = serde_json::json!({ "kind": "new", "project_id": "p1", "name": "fresh" });
        let sentence = "An agent is already being created or forked.";

        let plain = post_create_at(&app, "/api/v1/sessions", body.clone()).await;
        assert_eq!(plain.status(), StatusCode::CONFLICT);
        assert_eq!(
            plain.headers()[dux_core::answer::REASON_HEADER],
            "create-in-flight"
        );
        assert_eq!(
            plain.headers()[dux_core::client::stated::OPERATION_HEADER],
            "op-first"
        );
        let bytes = to_bytes(plain.into_body(), usize::MAX).await.unwrap();
        let json: serde_json::Value = serde_json::from_slice(&bytes).unwrap();
        assert_eq!(
            json,
            serde_json::json!({ "error": "create-in-flight", "message": sentence })
        );

        let followed = post_create_at(&app, "/api/v1/sessions?operation=1", body).await;
        assert_eq!(followed.status(), StatusCode::CONFLICT);
        assert_eq!(
            followed.headers()[dux_core::client::stated::OPERATION_HEADER],
            "op-first"
        );
        let bytes = to_bytes(followed.into_body(), usize::MAX).await.unwrap();
        let json: serde_json::Value = serde_json::from_slice(&bytes).unwrap();
        assert_eq!(json["message"], sentence);
        assert_eq!(json["operation"], "op-first");
    }

    /// With no open create record (a terminal UI started it), the followed
    /// refusal is the bare sentence, naming no operation.
    #[tokio::test]
    async fn a_followed_create_refused_with_no_create_record_names_no_operation() {
        let (tmp, mut engine) = engine_with_project_and_branch("feature-x");
        engine.mark_in_flight(dux_core::engine::InFlightKey::CreateAgent);
        // An open create-kind record that does not own the guard is not named.
        engine.open_operation(
            "op-lookup",
            dux_core::operations::OperationKind::AgentCreate,
        );
        let handle = crate::test_support::spawn_test_engine(engine, &tmp);
        let app = crate::server::router(handle);
        let body = serde_json::json!({ "kind": "new", "project_id": "p1", "name": "fresh" });

        let followed = post_create_at(&app, "/api/v1/sessions?operation=1", body).await;
        assert_eq!(followed.status(), StatusCode::CONFLICT);
        let bytes = to_bytes(followed.into_body(), usize::MAX).await.unwrap();
        let json: serde_json::Value = serde_json::from_slice(&bytes).unwrap();
        assert_eq!(
            json,
            serde_json::json!({
                "error": "create-in-flight",
                "message": "An agent is already being created or forked.",
            })
        );
    }

    /// A create for a FRESH name (no matching branch) is not refused by the
    /// preflight (it proceeds to dispatch).
    #[tokio::test]
    async fn create_does_not_refuse_a_fresh_name() {
        let (_tmp, app, project_id) = router_with_project_and_branch("feature-x");
        let resp = post_create(
            &app,
            serde_json::json!({
                "kind": "new",
                "project_id": project_id,
                "name": "brand-new-name",
            }),
        )
        .await;
        assert_ne!(
            resp.status(),
            StatusCode::CONFLICT,
            "a fresh name must not hit the existing-branch refusal"
        );
        wait_for_create_to_finish(&app, resp).await;
    }

    /// Boot a router whose engine has ONE session seeded straight into the
    /// SQLite store before bootstrap (the same seam the engine-actor tests
    /// use), so the pull-request routes can be exercised against a session
    /// that exists without creating a worktree or spawning a provider.
    fn router_with_seeded_session(id: &str) -> (dux_core::test_scratch::ScratchDir, axum::Router) {
        router_with_seeded_session_prepared(id, |_, _| {})
    }

    /// The same seeded router, with one last chance to touch the engine before
    /// the actor thread takes ownership of it. The pull-request busy guard is
    /// engine state no route can set up on its own (dispatching a real attach
    /// needs an authenticated `gh`), so the tests mark it here.
    fn router_with_seeded_session_prepared(
        id: &str,
        prepare: impl FnOnce(&mut dux_core::engine::Engine, &std::path::Path),
    ) -> (dux_core::test_scratch::ScratchDir, axum::Router) {
        let (tmp, handle) = seeded_session_handle(id, prepare);
        (tmp, crate::server::router(handle))
    }

    /// The engine handle [`router_with_seeded_session_prepared`] routes to.
    fn seeded_session_handle(
        id: &str,
        prepare: impl FnOnce(&mut dux_core::engine::Engine, &std::path::Path),
    ) -> (
        dux_core::test_scratch::ScratchDir,
        crate::engine_actor::EngineHandle,
    ) {
        let tmp = dux_core::test_scratch::ScratchDir::new();
        let paths = crate::test_support::test_paths(tmp.path());
        std::fs::create_dir_all(&paths.worktrees_root).unwrap();
        let store = dux_core::storage::SessionStore::open(&paths.sessions_db_path).unwrap();
        let now = chrono::Utc::now();
        store
            .create_session(&dux_core::model::AgentSession {
                id: id.to_string(),
                slot_tab_id: format!("{id}-slot"),
                provider: dux_core::model::ProviderKind::new("claude"),
                title: Some("seeded".to_string()),
                started_providers: Vec::new(),
                desired_running: false,
                auto_reopen_enabled: false,
                status: dux_core::model::SessionStatus::Detached,
                created_at: now,
                updated_at: now,
                last_focused_tab: None,
                workspace: dux_core::model::AgentWorkspace::Managed(
                    dux_core::model::ManagedWorkspace {
                        project_id: "p1".to_string(),
                        project_path: None,
                        source_branch: "main".to_string(),
                        branch_name: "feat".to_string(),
                        initial_branch: "feat".to_string(),
                        branch_provenance: dux_core::model::BranchProvenance::CreatedByDux,
                        worktree_path: tmp.path().to_string_lossy().to_string(),
                    },
                ),
            })
            .unwrap();
        drop(store);
        let mut engine = crate::test_support::bootstrap_test_engine(&paths).unwrap();
        prepare(&mut engine, tmp.path());
        let handle = crate::test_support::spawn_test_engine(engine, &tmp);
        (tmp, handle)
    }

    async fn send_json(
        app: &axum::Router,
        method: &str,
        uri: &str,
        body: Option<serde_json::Value>,
    ) -> axum::response::Response {
        let builder = Request::builder().method(method).uri(uri);
        let req = match body {
            Some(b) => builder
                .header("content-type", "application/json")
                .body(axum::body::Body::from(b.to_string()))
                .unwrap(),
            None => builder.body(axum::body::Body::empty()).unwrap(),
        };
        app.clone().oneshot(req).await.unwrap()
    }

    /// A title change that also renames the git branch goes on after the answer,
    /// so the route answers `202` with its record even though the client did not
    /// ask to follow it.
    #[tokio::test]
    async fn a_branch_rename_answers_its_record_without_being_asked_to_follow() {
        let (_tmp, app) = router_with_seeded_session("s1");
        let (status, operation, record) = answer_of(
            &app,
            Request::patch("/api/v1/sessions/s1")
                .header("content-type", "application/json")
                .body(axum::body::Body::from(
                    serde_json::json!({ "title": "renamed", "rename_branch": true }).to_string(),
                ))
                .unwrap(),
        )
        .await;
        assert_eq!(status, StatusCode::ACCEPTED, "{record}");
        assert!(operation.is_some(), "the record was not named: {record}");
        assert_eq!(record["kind"], "agent.rename", "{record}");
    }

    /// A provider no configured provider matches is answered `400 invalid`,
    /// naming the field it stopped at, before any other field is applied.
    #[tokio::test]
    async fn an_agent_provider_that_is_not_configured_is_invalid_naming_the_field() {
        let (_tmp, app) = router_with_seeded_session("s1");
        let resp = send_json(
            &app,
            "PATCH",
            "/api/v1/sessions/s1",
            Some(serde_json::json!({ "provider": "nope", "auto_reopen": true })),
        )
        .await;
        let status = resp.status();
        let reason = resp.headers().get(dux_core::answer::REASON_HEADER).cloned();
        let field = resp
            .headers()
            .get(dux_core::client::stated::FIELD_HEADER)
            .cloned();
        let bytes = to_bytes(resp.into_body(), usize::MAX).await.unwrap();
        let body: serde_json::Value = serde_json::from_slice(&bytes).unwrap();
        assert_eq!(status, StatusCode::BAD_REQUEST, "{body}");
        assert_eq!(
            reason,
            Some(axum::http::HeaderValue::from_static("invalid")),
            "{body}"
        );
        assert_eq!(
            field,
            Some(axum::http::HeaderValue::from_static("provider")),
            "{body}"
        );
        assert_eq!(body["error"], "invalid", "{body}");
        assert!(
            body["message"]
                .as_str()
                .is_some_and(|message| message.contains("is not configured")),
            "{body}"
        );
    }

    #[tokio::test]
    async fn session_delete_reports_a_launch_refusal_as_conflict() {
        let (_tmp, app) = router_with_seeded_session_prepared("s1", |engine, _| {
            engine.mark_in_flight(dux_core::engine::InFlightKey::AgentLaunch(
                engine
                    .slot_tab_id_of(dux_core::ids::SessionIdRef::new("s1"))
                    .to_owned(),
            ));
        });

        let response = send_json(
            &app,
            "DELETE",
            "/api/v1/sessions/s1?delete_worktree=true",
            None,
        )
        .await;

        assert_eq!(response.status(), StatusCode::CONFLICT);
        let body = to_bytes(response.into_body(), usize::MAX).await.unwrap();
        assert!(String::from_utf8_lossy(&body).contains("still launching"));
    }

    /// A delete dux tried whose agent record could not be cleaned up is
    /// answered as dux's failure, with the engine's sentence.
    #[tokio::test]
    async fn session_delete_whose_cleanup_fails_answers_failed() {
        let (_tmp, app) = router_with_seeded_session_prepared("s1", |engine, _| {
            rusqlite::Connection::open(&engine.paths.sessions_db_path)
                .unwrap()
                .execute("DROP TABLE session_prs", [])
                .unwrap();
        });

        let response = send_json(&app, "DELETE", "/api/v1/sessions/s1", None).await;

        assert_eq!(response.status(), StatusCode::INTERNAL_SERVER_ERROR);
        assert_eq!(response.headers()["x-dux-reason"], "failed");
        let body: serde_json::Value =
            serde_json::from_slice(&to_bytes(response.into_body(), usize::MAX).await.unwrap())
                .unwrap();
        assert_eq!(body["error"], "failed");
        assert!(
            body["message"]
                .as_str()
                .is_some_and(|message| message.starts_with("Session cleanup failed")),
            "{body}"
        );
    }

    /// An attach on an id no session has is the truthful 404, not the gh-gate 400
    /// (the handler checks existence before dispatching).
    #[tokio::test]
    async fn attach_pull_request_404_for_unknown_session() {
        let (_tmp, app) = router_no_auth();
        let resp = send_json(
            &app,
            "POST",
            "/api/v1/sessions/ghost/pull-requests",
            Some(serde_json::json!({ "pr": "#12" })),
        )
        .await;
        assert_eq!(resp.status(), StatusCode::NOT_FOUND);
        let _ = to_bytes(resp.into_body(), usize::MAX).await.unwrap();
    }

    /// A body without the `pr` field, or a query that cannot be read, on a
    /// REAL session is an invalid request said in the envelope, never a 422 or
    /// a dispatch. On a ghost id the existence check runs first, so even a
    /// malformed body gets the truthful 404.
    #[tokio::test]
    async fn attach_pull_request_400_for_malformed_body() {
        let (_tmp, app) = router_with_seeded_session("s1");
        for (uri, body) in [
            (
                "/api/v1/sessions/s1/pull-requests",
                serde_json::json!({ "reference": "#12" }),
            ),
            (
                "/api/v1/sessions/s1/pull-requests?operation=yes",
                serde_json::json!({ "pr": "#12" }),
            ),
        ] {
            let resp = send_json(&app, "POST", uri, Some(body)).await;
            let status = resp.status();
            let reason = resp.headers().get(dux_core::answer::REASON_HEADER).cloned();
            let bytes = to_bytes(resp.into_body(), usize::MAX).await.unwrap();
            let body: serde_json::Value = serde_json::from_slice(&bytes)
                .unwrap_or_else(|_| String::from_utf8_lossy(&bytes).into());
            assert_eq!(
                (status, reason),
                (
                    StatusCode::BAD_REQUEST,
                    Some(axum::http::HeaderValue::from_static("invalid"))
                ),
                "{uri}: {body}"
            );
            assert_eq!(body["error"], "invalid", "{uri}: {body}");
            assert!(
                body["message"]
                    .as_str()
                    .is_some_and(|message| message.starts_with("dux could not read the request")),
                "{uri}: {body}"
            );
        }

        let resp = send_json(
            &app,
            "POST",
            "/api/v1/sessions/ghost/pull-requests",
            Some(serde_json::json!({ "reference": "#12" })),
        )
        .await;
        assert_eq!(
            resp.status(),
            StatusCode::NOT_FOUND,
            "existence is checked before the body is read"
        );
    }

    /// Boot a router whose engine has the seeded session, its project (at a
    /// plain NON-GitHub directory), and gh reported available, without ever
    /// touching a real gh: the gate fields are preset before the actor spawns,
    /// and the boot probe runs against the stand-in gh script. The attach
    /// worker then resolves the project's remote (none: not even a git repo),
    /// refuses the bare number BEFORE any `gh pr view`, and reports through
    /// the keyed op, so the happy HTTP path is testable with zero gh calls.
    fn router_with_seeded_session_and_gh(
        id: &str,
    ) -> (dux_core::test_scratch::ScratchDir, axum::Router) {
        let tmp = dux_core::test_scratch::ScratchDir::new();
        let paths = crate::test_support::test_paths(tmp.path());
        std::fs::create_dir_all(&paths.worktrees_root).unwrap();
        let project_dir = tmp.path().join("plain-project");
        std::fs::create_dir_all(&project_dir).unwrap();
        std::fs::write(
            &paths.config_path,
            format!(
                "[[projects]]\nid = \"p1\"\npath = \"{}\"\nname = \"Plain\"\n",
                project_dir.to_string_lossy()
            ),
        )
        .unwrap();
        let store = dux_core::storage::SessionStore::open(&paths.sessions_db_path).unwrap();
        let now = chrono::Utc::now();
        store
            .create_session(&dux_core::model::AgentSession {
                id: id.to_string(),
                slot_tab_id: format!("{id}-slot"),
                provider: dux_core::model::ProviderKind::new("claude"),
                title: Some("seeded".to_string()),
                started_providers: Vec::new(),
                desired_running: false,
                auto_reopen_enabled: false,
                status: dux_core::model::SessionStatus::Detached,
                created_at: now,
                updated_at: now,
                last_focused_tab: None,
                workspace: dux_core::model::AgentWorkspace::Managed(
                    dux_core::model::ManagedWorkspace {
                        project_id: "p1".to_string(),
                        project_path: None,
                        source_branch: "main".to_string(),
                        branch_name: "feat".to_string(),
                        initial_branch: "feat".to_string(),
                        branch_provenance: dux_core::model::BranchProvenance::CreatedByDux,
                        worktree_path: project_dir.to_string_lossy().to_string(),
                    },
                ),
            })
            .unwrap();
        drop(store);
        let mut engine = crate::test_support::bootstrap_test_engine(&paths).unwrap();
        // The gate the dispatch checks, preset so the PUT cannot race the boot
        // probe; the probe itself is pointed at the stand-in gh so enabling
        // the integration never runs a real gh.
        engine.github_integration_enabled = true;
        engine.gh_status = dux_core::model::GhStatus::Available;
        engine.gh_probe.program =
            dux_core::gh::probe_test_support::stand_in_gh_serving(tmp.path(), &["github.com"])
                .into();
        let handle = crate::test_support::spawn_test_engine(engine, &tmp);
        (tmp, crate::server::router(handle))
    }

    /// The happy HTTP path: a POST on a real session with gh available replies
    /// `202 Accepted` immediately (no blocking on the lookup) with the attach's
    /// own record, waiting on its lookup under the same id, followed or not.
    #[tokio::test]
    async fn attach_pull_request_answers_its_record() {
        for uri in [
            "/api/v1/sessions/s1/pull-requests",
            "/api/v1/sessions/s1/pull-requests?operation=1",
        ] {
            let (_tmp, app) = router_with_seeded_session_and_gh("s1");
            let resp = send_json(&app, "POST", uri, Some(serde_json::json!({ "pr": "#42" }))).await;
            let status = resp.status();
            let header = |name: &str| {
                resp.headers()
                    .get(name)
                    .map(|value| value.to_str().unwrap().to_string())
            };
            let location = header("location");
            let operation = header(dux_core::client::stated::OPERATION_HEADER);
            let bytes = to_bytes(resp.into_body(), usize::MAX).await.unwrap();
            assert_eq!(
                status,
                StatusCode::ACCEPTED,
                "{uri}: {}",
                String::from_utf8_lossy(&bytes)
            );
            let record: serde_json::Value = serde_json::from_slice(&bytes).unwrap();
            assert_eq!(record["kind"], "pr.attach", "{uri}: {record}");
            let id = record["id"].as_str().expect("the record's id");
            assert!(id.starts_with("op-"), "got {id:?}");
            assert_eq!(location, Some(format!("/api/v1/operations/{id}")), "{uri}");
            assert_eq!(operation.as_deref(), Some(id), "{uri}");
        }
    }

    /// With a real session but no usable gh (the test engine never probes gh,
    /// so its status stays Unknown), the dispatch refuses synchronously with a
    /// message naming gh, answered as refused.
    #[tokio::test]
    async fn attach_pull_request_refusal_mentions_gh_when_unavailable() {
        let (_tmp, app) = router_with_seeded_session("s1");
        let resp = send_json(
            &app,
            "POST",
            "/api/v1/sessions/s1/pull-requests",
            Some(serde_json::json!({ "pr": "#12" })),
        )
        .await;
        assert_eq!(resp.status(), StatusCode::UNPROCESSABLE_ENTITY);
        let bytes = to_bytes(resp.into_body(), usize::MAX).await.unwrap();
        let msg = String::from_utf8_lossy(&bytes);
        assert!(
            msg.contains("gh"),
            "the refusal must name the gh CLI, got: {msg}"
        );
    }

    /// The routes that change one agent's pull requests, each with a body
    /// naming `#12` of `o/r`.
    fn pull_request_change_routes(id: &str) -> Vec<(&'static str, String, serde_json::Value)> {
        let pr = serde_json::json!({ "host": "github.com", "owner_repo": "o/r", "number": 12 });
        let base = format!("/api/v1/sessions/{id}/pull-requests");
        vec![
            ("POST", format!("{base}/detach"), pr.clone()),
            ("POST", format!("{base}/hide"), pr.clone()),
            ("POST", format!("{base}/show"), pr.clone()),
            (
                "PUT",
                format!("{base}/sort"),
                serde_json::json!({ "mode": "manual" }),
            ),
            (
                "POST",
                format!("{base}/move"),
                serde_json::json!({ "pr": pr.clone(), "to": "top" }),
            ),
            (
                "PUT",
                format!("{base}/order"),
                serde_json::json!({ "order": [pr] }),
            ),
        ]
    }

    /// Every pull-request route answers an id no session has with a 404, the
    /// branch list included.
    #[tokio::test]
    async fn the_pull_request_routes_404_for_an_unknown_session() {
        let (_tmp, app) = router_no_auth();
        for (method, uri, body) in pull_request_change_routes("ghost") {
            let resp = send_json(&app, method, &uri, Some(body)).await;
            assert_eq!(resp.status(), StatusCode::NOT_FOUND, "{method} {uri}");
        }
        let resp = send_json(
            &app,
            "GET",
            "/api/v1/sessions/ghost/pull-requests/branches",
            None,
        )
        .await;
        assert_eq!(resp.status(), StatusCode::NOT_FOUND);
    }

    /// Read a route's answer as its status, its reason header, and its JSON body.
    async fn read_answer(
        resp: axum::response::Response,
    ) -> (StatusCode, Option<String>, serde_json::Value) {
        let status = resp.status();
        let reason = resp
            .headers()
            .get(dux_core::answer::REASON_HEADER)
            .and_then(|v| v.to_str().ok())
            .map(str::to_string);
        let bytes = to_bytes(resp.into_body(), usize::MAX).await.unwrap();
        let body: serde_json::Value = serde_json::from_slice(&bytes).unwrap();
        (status, reason, body)
    }

    fn router_with_standalone_session(
        id: &str,
        title: &str,
    ) -> (dux_core::test_scratch::ScratchDir, axum::Router) {
        let tmp = dux_core::test_scratch::ScratchDir::new();
        let paths = crate::test_support::test_paths(tmp.path());
        std::fs::create_dir_all(&paths.worktrees_root).unwrap();
        let folder = tmp.path().join(title);
        std::fs::create_dir_all(&folder).unwrap();
        let store = dux_core::storage::SessionStore::open(&paths.sessions_db_path).unwrap();
        let now = chrono::Utc::now();
        store
            .create_session(&dux_core::model::AgentSession {
                id: id.to_string(),
                slot_tab_id: format!("{id}-slot"),
                provider: dux_core::model::ProviderKind::new("claude"),
                title: Some(title.to_string()),
                started_providers: Vec::new(),
                desired_running: false,
                auto_reopen_enabled: false,
                status: dux_core::model::SessionStatus::Detached,
                created_at: now,
                updated_at: now,
                last_focused_tab: None,
                workspace: dux_core::model::AgentWorkspace::Folder(
                    dux_core::model::FolderWorkspace::chosen(folder.to_string_lossy().into_owned()),
                ),
            })
            .unwrap();
        drop(store);
        let mut engine = crate::test_support::bootstrap_test_engine(&paths).unwrap();
        engine.github_integration_enabled = true;
        engine.gh_status = dux_core::model::GhStatus::Available;
        engine.gh_probe.program = dux_core::gh::probe_test_support::stand_in_gh_with_pull_request(
            tmp.path(),
            &[("github.com", "ssh")],
            Ok(
                r#"{"number":77,"title":"Stand-in attach answer","state":"OPEN","headRefName":"feature"}"#,
            ),
        )
        .into();
        engine.set_github_host_policy(dux_core::gh::GithubHostPolicy::Hosts(
            ["github.com".to_string()].into(),
        ));
        let handle = crate::test_support::spawn_test_engine(engine, &tmp);
        (tmp, crate::server::router(handle))
    }

    /// Standalone agent pull-request routes: a bare number is refused with prose
    /// segments for chips; a qualified reference is accepted (202); sort works
    /// (200); and branches stays refused (422).
    #[tokio::test]
    async fn standalone_agent_pull_request_routes_enforce_bare_number_chips_and_allow_manual_prs() {
        let (_tmp, app) = router_with_standalone_session("sa1", "notes");

        // 1. Bare number is refused synchronously with segments for chips.
        let (status, reason, body) = read_answer(
            send_json(
                &app,
                "POST",
                "/api/v1/sessions/sa1/pull-requests",
                Some(serde_json::json!({ "pr": "123" })),
            )
            .await,
        )
        .await;
        assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY, "{body}");
        assert_eq!(reason.as_deref(), Some("refused"), "{body}");
        assert_eq!(body["error"], "refused", "{body}");
        assert!(
            body["message"]
                .as_str()
                .is_some_and(|m| m.contains("standalone agent")
                    && m.contains("no repository of its own")
                    && m.contains("owner/repo#123")),
            "{body}"
        );
        let segments = body["segments"]
            .as_array()
            .expect("bare-number refusal must include prose segments for chips");
        assert!(
            segments.contains(&serde_json::json!({ "name": "notes", "quoted": true }))
                && segments
                    .contains(&serde_json::json!({ "name": "owner/repo#123", "quoted": false })),
            "expected agent and example chips in {segments:?}"
        );

        // 2. Manual PR sort works on standalone agent.
        let resp = send_json(
            &app,
            "PUT",
            "/api/v1/sessions/sa1/pull-requests/sort",
            Some(serde_json::json!({ "mode": "manual" })),
        )
        .await;
        assert_eq!(resp.status(), StatusCode::OK);

        // 3. Branches route stays refused on standalone agent.
        let (status, reason, body) = read_answer(
            send_json(
                &app,
                "GET",
                "/api/v1/sessions/sa1/pull-requests/branches",
                None,
            )
            .await,
        )
        .await;
        assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY, "{body}");
        assert_eq!(reason.as_deref(), Some("refused"), "{body}");
        assert!(
            body["message"]
                .as_str()
                .is_some_and(|m| m.contains("standalone agent")),
            "{body}"
        );

        // 4. Qualified reference is accepted with 202 and an attach operation
        // record; the lookup itself went through the stand-in gh, whose answer
        // is what the agent ends up holding.
        let (status, _, record) = read_answer(
            send_json(
                &app,
                "POST",
                "/api/v1/sessions/sa1/pull-requests",
                Some(serde_json::json!({ "pr": "https://github.com/acme/repo/pull/77" })),
            )
            .await,
        )
        .await;
        assert_eq!(status, StatusCode::ACCEPTED, "{record}");
        assert_eq!(record["kind"], "pr.attach", "{record}");
        let id = record["id"].as_str().expect("the attach's record id");
        let (status, _, operation) = read_answer(
            send_json(
                &app,
                "GET",
                &format!("/api/v1/operations/{id}?wait_seconds=20"),
                None,
            )
            .await,
        )
        .await;
        assert_eq!(status, StatusCode::OK, "{operation}");
        assert_eq!(operation["state"], "succeeded", "{operation}");
        let (status, _, session) =
            read_answer(send_json(&app, "GET", "/api/v1/sessions/sa1", None).await).await;
        assert_eq!(status, StatusCode::OK, "{session}");
        assert!(
            session["prs"].as_array().is_some_and(|prs| prs
                .iter()
                .any(|pr| { pr["number"] == 77 && pr["title"] == "Stand-in attach answer" })),
            "the attach must carry the stand-in gh's answer, got {session}"
        );
    }

    /// Each ordering route answers `?operation=1`, as the command line sends it,
    /// with `202` and a finished record of its own kind.
    #[tokio::test]
    async fn every_ordering_route_answers_a_followed_change_with_its_record() {
        let (_tmp, app) = router_with_seeded_session("s1");
        let routes = [
            (
                "/api/v1/sidebar/order?operation=1",
                serde_json::json!({
                    "expected_session_ids": ["s1"],
                    "expected_terminal_ids": [],
                    "expected_sort": "active",
                    "session_ids": ["s1"],
                    "terminal_ids": [],
                    "placements": [],
                    "sort": "manual",
                }),
                "sidebar.move",
            ),
            (
                "/api/v1/projects/reorder?operation=1",
                serde_json::json!({ "project_ids": [], "expected_project_ids": [] }),
                "project.move",
            ),
            (
                "/api/v1/sessions/s1/tabs/reorder?operation=1",
                serde_json::json!({ "tab_ids": ["s1-slot"], "expected_tab_ids": ["s1-slot"] }),
                "tab.move",
            ),
        ];
        for (uri, body, kind) in routes {
            let resp = send_json(&app, "POST", uri, Some(body)).await;
            let status = resp.status();
            let bytes = to_bytes(resp.into_body(), usize::MAX).await.unwrap();
            assert_eq!(
                status,
                StatusCode::ACCEPTED,
                "{uri}: {}",
                String::from_utf8_lossy(&bytes)
            );
            let record: serde_json::Value = serde_json::from_slice(&bytes).unwrap();
            assert_eq!(record["kind"], kind, "{uri}");
            assert_eq!(record["state"], "succeeded", "{uri}: {record}");
        }
    }

    /// A create whose record ended succeeded at dispatch answers `201` with
    /// the agent it made and its `Location`, and the same request sent again
    /// under its key answers that agent with `200`.
    #[tokio::test]
    async fn a_create_that_ended_at_once_answers_created_with_the_agent() {
        let (tmp, handle) = seeded_session_handle("s1", |_, _| {});
        let app =
            crate::server::router(crate::engine_actor::rewriting_outcomes(handle, |outcome| {
                if let Some(record) = outcome.operation.as_mut() {
                    record.state = dux_core::operations::OperationState::Succeeded;
                    record.created = vec!["s1".to_string()];
                }
            }));
        let folder = tmp.path().join("plain");
        std::fs::create_dir_all(&folder).unwrap();
        let create = || {
            Request::post("/api/v1/sessions")
                .header("content-type", "application/json")
                .header("idempotency-key", "made-at-once")
                .body(axum::body::Body::from(
                    serde_json::json!({ "kind": "standalone", "folder": folder }).to_string(),
                ))
                .unwrap()
        };

        let resp = app.clone().oneshot(create()).await.unwrap();
        let status = resp.status();
        let location = resp
            .headers()
            .get(axum::http::header::LOCATION)
            .map(|value| value.to_str().unwrap().to_string());
        let bytes = to_bytes(resp.into_body(), usize::MAX).await.unwrap();
        let body: serde_json::Value = serde_json::from_slice(&bytes).unwrap();
        assert_eq!(status, StatusCode::CREATED, "{body}");
        assert_eq!(location.as_deref(), Some("/api/v1/sessions/s1"));
        assert_eq!(body["id"], "s1", "{body}");
        assert_eq!(body["title"], "seeded", "the agent itself: {body}");

        let resp = app.oneshot(create()).await.unwrap();
        let status = resp.status();
        let bytes = to_bytes(resp.into_body(), usize::MAX).await.unwrap();
        let body: serde_json::Value = serde_json::from_slice(&bytes).unwrap();
        assert_eq!(status, StatusCode::OK, "{body}");
        assert_eq!(body["id"], "s1", "{body}");
    }

    /// Every followed ordering and pull-request change whose record cannot be
    /// found is accepted without it, never answered as dux's failure.
    #[tokio::test]
    async fn every_followed_change_without_its_record_is_accepted_without_it() {
        let (_tmp, handle) = seeded_session_handle("s1", |engine, _| {
            let mut found = dux_core::model::AgentPr::found(
                &dux_core::model::PrInfo {
                    number: 12,
                    host: "github.com".to_string(),
                    owner_repo: "o/r".to_string(),
                    title: "Found".to_string(),
                    ..Default::default()
                },
                chrono::Utc::now(),
            );
            found.attached = true;
            engine
                .session_store
                .replace_agent_prs("s1", &[found], &dux_core::model::PrPrefs::default())
                .unwrap();
        });
        let app = crate::server::router(crate::engine_actor::answering_without_records(handle));
        let mut routes: Vec<(&str, String, serde_json::Value)> = vec![
            (
                "POST",
                "/api/v1/sidebar/order".to_string(),
                serde_json::json!({
                    "expected_session_ids": ["s1"],
                    "expected_terminal_ids": [],
                    "expected_sort": "active",
                    "session_ids": ["s1"],
                    "terminal_ids": [],
                    "placements": [],
                    "sort": "manual",
                }),
            ),
            (
                "POST",
                "/api/v1/projects/reorder".to_string(),
                serde_json::json!({ "project_ids": [], "expected_project_ids": [] }),
            ),
            (
                "POST",
                "/api/v1/sessions/s1/tabs/reorder".to_string(),
                serde_json::json!({ "tab_ids": ["s1-slot"], "expected_tab_ids": ["s1-slot"] }),
            ),
        ];
        routes.extend(pull_request_change_routes("s1"));
        for (method, uri, body) in routes {
            let resp = send_json(&app, method, &format!("{uri}?operation=1"), Some(body)).await;
            let status = resp.status();
            let accepted = resp
                .headers()
                .get(dux_core::client::stated::ACCEPTED_HEADER)
                .map(|value| value.to_str().unwrap().to_string());
            let reason = resp.headers().get(dux_core::answer::REASON_HEADER).cloned();
            let bytes = to_bytes(resp.into_body(), usize::MAX).await.unwrap();
            assert_eq!(
                (status, accepted.as_deref(), reason),
                (
                    StatusCode::ACCEPTED,
                    Some(dux_core::client::stated::ACCEPTED_WITHOUT_RECORD),
                    None
                ),
                "{method} {uri}: {}",
                String::from_utf8_lossy(&bytes)
            );
        }
    }

    /// Every pull-request change answers `?operation=1` with `202` and a
    /// record of its own kind, finished inside the call, and without it a
    /// plain `200`. A position outside the list is refused with the range, a
    /// pull request the agent does not have is a 404, and the branch list
    /// reads the agent's branches.
    #[tokio::test]
    async fn every_pull_request_change_answers_a_followed_change_with_its_record() {
        let (_tmp, app) = router_with_seeded_session_prepared("s1", |engine, _| {
            let mut found = dux_core::model::AgentPr::found(
                &dux_core::model::PrInfo {
                    number: 12,
                    host: "github.com".to_string(),
                    owner_repo: "o/r".to_string(),
                    title: "Found".to_string(),
                    ..Default::default()
                },
                chrono::Utc::now(),
            );
            found.attached = true;
            found.head_branch = Some("feat".to_string());
            engine
                .session_store
                .replace_agent_prs("s1", &[found], &dux_core::model::PrPrefs::default())
                .unwrap();
        });
        let kinds = [
            "pr.detach",
            "pr.hide",
            "pr.show",
            "pr.sort",
            "pr.move",
            "pr.move",
        ];
        for ((method, uri, body), kind) in pull_request_change_routes("s1").into_iter().zip(kinds) {
            let resp = send_json(&app, method, &format!("{uri}?operation=1"), Some(body)).await;
            let status = resp.status();
            let bytes = to_bytes(resp.into_body(), usize::MAX).await.unwrap();
            assert_eq!(
                status,
                StatusCode::ACCEPTED,
                "{method} {uri}: {}",
                String::from_utf8_lossy(&bytes)
            );
            let record: serde_json::Value = serde_json::from_slice(&bytes).unwrap();
            assert_eq!(record["kind"], kind, "{method} {uri}");
            assert_eq!(record["state"], "succeeded", "{method} {uri}: {record}");
        }

        let (method, uri, body) = pull_request_change_routes("s1").remove(3);
        let resp = send_json(&app, method, &uri, Some(body)).await;
        assert_eq!(
            resp.status(),
            StatusCode::OK,
            "unfollowed, a change is a 200"
        );

        let resp = send_json(
            &app,
            "POST",
            "/api/v1/sessions/s1/pull-requests/move",
            Some(serde_json::json!({
                "pr": { "host": "github.com", "owner_repo": "o/r", "number": 12 },
                "to": 3,
            })),
        )
        .await;
        assert_eq!(resp.status(), StatusCode::UNPROCESSABLE_ENTITY);
        let bytes = to_bytes(resp.into_body(), usize::MAX).await.unwrap();
        let json: serde_json::Value = serde_json::from_slice(&bytes).unwrap();
        assert_eq!(
            json,
            serde_json::json!({
                "error": "refused",
                "message": "\"seeded\" shows 1 pull request; a position is 1 to 1.",
                "segments": [
                    { "name": "seeded", "quoted": true },
                    " shows 1 pull request; a position is 1 to 1."
                ],
            })
        );

        let resp = send_json(
            &app,
            "POST",
            "/api/v1/sessions/s1/pull-requests/hide",
            Some(serde_json::json!({ "host": "github.com", "owner_repo": "o/r", "number": 99 })),
        )
        .await;
        assert_eq!(resp.status(), StatusCode::NOT_FOUND);
        assert_eq!(
            resp.headers()[dux_core::answer::SUBJECT_HEADER],
            "pull-request"
        );

        let resp = send_json(
            &app,
            "GET",
            "/api/v1/sessions/s1/pull-requests/branches",
            None,
        )
        .await;
        assert_eq!(resp.status(), StatusCode::OK);
        let bytes = to_bytes(resp.into_body(), usize::MAX).await.unwrap();
        let view: serde_json::Value = serde_json::from_slice(&bytes).unwrap();
        assert_eq!(view["branches"][0]["name"], "feat");
        assert_eq!(view["branches"][0]["current"], true);
    }

    /// With the hide-finished toggle on, the agent's own read lists the merged
    /// pull request under the hidden ones, marked as hidden because it is
    /// finished; showing it by hand changes nothing, and toggling again brings
    /// it back.
    #[tokio::test]
    async fn the_hide_finished_toggle_moves_a_merged_pull_request_under_hidden_in_the_api() {
        let (_tmp, app) = router_with_seeded_session_prepared("s1", |engine, _| {
            engine.github_integration_enabled = true;
            let row = |number: u64, state: dux_core::model::PrState| {
                let mut row = dux_core::model::AgentPr::found(
                    &dux_core::model::PrInfo {
                        number,
                        host: "github.com".to_string(),
                        owner_repo: "o/r".to_string(),
                        state,
                        title: format!("PR {number}"),
                        ..Default::default()
                    },
                    chrono::Utc::now(),
                );
                row.head_branch = Some("feat".to_string());
                row
            };
            engine
                .session_store
                .replace_agent_prs(
                    "s1",
                    &[
                        row(12, dux_core::model::PrState::Open),
                        row(11, dux_core::model::PrState::Merged),
                    ],
                    &dux_core::model::PrPrefs::default(),
                )
                .unwrap();
            engine.seed_pull_requests_from_store();
        });
        let session = |app: axum::Router| async move {
            let resp = send_json(&app, "GET", "/api/v1/sessions/s1", None).await;
            let bytes = to_bytes(resp.into_body(), usize::MAX).await.unwrap();
            serde_json::from_slice::<serde_json::Value>(&bytes).unwrap()
        };
        let numbers = |list: &serde_json::Value| -> Vec<u64> {
            list.as_array()
                .unwrap()
                .iter()
                .map(|pr| pr["number"].as_u64().unwrap())
                .collect()
        };
        assert_eq!(numbers(&session(app.clone()).await["prs"]), vec![12, 11]);

        let resp = send_json(
            &app,
            "POST",
            "/api/v1/ui/toggle-hide-finished-pull-requests",
            None,
        )
        .await;
        assert_eq!(resp.status(), StatusCode::OK);
        let view = session(app.clone()).await;
        assert_eq!(numbers(&view["prs"]), vec![12]);
        assert_eq!(numbers(&view["prs_hidden"]), vec![11]);
        assert_eq!(view["prs_hidden"][0]["hidden_reason"], "finished");

        let resp = send_json(
            &app,
            "POST",
            "/api/v1/sessions/s1/pull-requests/show",
            Some(serde_json::json!({ "host": "github.com", "owner_repo": "o/r", "number": 11 })),
        )
        .await;
        assert_eq!(resp.status(), StatusCode::UNPROCESSABLE_ENTITY);
        assert_eq!(resp.headers()[dux_core::answer::REASON_HEADER], "refused");
        let bytes = to_bytes(resp.into_body(), usize::MAX).await.unwrap();
        let body: serde_json::Value = serde_json::from_slice(&bytes).unwrap();
        assert!(
            body["message"]
                .as_str()
                .is_some_and(|message| message.contains("hidden because it is finished")),
            "{body}"
        );
        assert_eq!(numbers(&session(app.clone()).await["prs_hidden"]), vec![11]);

        send_json(
            &app,
            "POST",
            "/api/v1/ui/toggle-hide-finished-pull-requests",
            None,
        )
        .await;
        assert_eq!(numbers(&session(app.clone()).await["prs"]), vec![12, 11]);
    }

    /// A pull-request change that took effect in memory and could not be
    /// saved is answered half-saved with dux's sentence and the change it
    /// applied, and the agent shows the change afterwards; a drop onto a list
    /// that changed under it is refused; neither is a 200 with the error inside.
    #[tokio::test]
    async fn a_pull_request_change_dux_did_not_make_is_not_answered_as_done() {
        let seeded = |engine: &mut dux_core::engine::Engine| {
            engine.github_integration_enabled = true;
            let mut found = dux_core::model::AgentPr::found(
                &dux_core::model::PrInfo {
                    number: 12,
                    host: "github.com".to_string(),
                    owner_repo: "o/r".to_string(),
                    title: "Found".to_string(),
                    ..Default::default()
                },
                chrono::Utc::now(),
            );
            found.head_branch = Some("feat".to_string());
            engine
                .session_store
                .replace_agent_prs("s1", &[found], &dux_core::model::PrPrefs::default())
                .unwrap();
            engine.seed_pull_requests_from_store();
        };
        let pr = serde_json::json!({ "host": "github.com", "owner_repo": "o/r", "number": 12 });

        for query in ["", "?operation=1"] {
            let (_tmp, app) = router_with_seeded_session_prepared("s1", |engine, _| {
                seeded(engine);
                rusqlite::Connection::open(&engine.paths.sessions_db_path)
                    .unwrap()
                    .execute("DROP TABLE session_pull_requests", [])
                    .unwrap();
            });
            let resp = send_json(
                &app,
                "POST",
                &format!("/api/v1/sessions/s1/pull-requests/hide{query}"),
                Some(pr.clone()),
            )
            .await;
            assert_eq!(resp.status(), StatusCode::INTERNAL_SERVER_ERROR, "{query}");
            assert_eq!(
                resp.headers()[dux_core::answer::REASON_HEADER],
                "half-saved",
                "{query}"
            );
            assert_eq!(
                resp.headers()[dux_core::client::stated::DONE_HEADER],
                "hide",
                "{query}"
            );
            // The change's record is discarded with the answer, so the answer
            // names none.
            assert_eq!(
                resp.headers()
                    .get(dux_core::client::stated::OPERATION_HEADER),
                None,
                "{query}"
            );
            let bytes = to_bytes(resp.into_body(), usize::MAX).await.unwrap();
            let body: serde_json::Value = serde_json::from_slice(&bytes).unwrap();
            assert_eq!(body["error"], "half-saved", "{query}: {body}");
            assert!(
                body["message"].as_str().is_some_and(|message| {
                    message.starts_with("Could not save the change")
                        && message.ends_with("It holds until dux restarts.")
                }),
                "{query}: {body}"
            );
            let resp = send_json(&app, "GET", "/api/v1/sessions/s1", None).await;
            let bytes = to_bytes(resp.into_body(), usize::MAX).await.unwrap();
            let session: serde_json::Value = serde_json::from_slice(&bytes).unwrap();
            assert_eq!(session["prs_hidden"][0]["number"], 12, "{query}: {session}");
        }

        let (_tmp, app) = router_with_seeded_session_prepared("s1", |engine, _| seeded(engine));
        let stale = serde_json::json!({
            "order": [{ "host": "github.com", "owner_repo": "o/r", "number": 99 }]
        });
        let resp = send_json(
            &app,
            "PUT",
            "/api/v1/sessions/s1/pull-requests/order",
            Some(stale),
        )
        .await;
        assert_eq!(resp.status(), StatusCode::CONFLICT);
        assert_eq!(resp.headers()[dux_core::answer::REASON_HEADER], "changed");
        assert_eq!(resp.headers()[dux_core::answer::SUBJECT_HEADER], "list");
        let bytes = to_bytes(resp.into_body(), usize::MAX).await.unwrap();
        let body: serde_json::Value = serde_json::from_slice(&bytes).unwrap();
        assert!(
            body["message"]
                .as_str()
                .is_some_and(|message| message.contains("changed while you were dragging")),
            "{body}"
        );
    }

    /// While an attach is resolving for the agent, every one of its
    /// pull-request routes answers 409 with the engine's own refusal text: the
    /// same busy-refusal code the create and delete in-flight guards use.
    #[tokio::test]
    async fn the_pull_request_routes_409_while_an_attach_is_resolving() {
        let mut cases = vec![(
            "POST",
            "/api/v1/sessions/s1/pull-requests".to_string(),
            serde_json::json!({ "pr": "#12" }),
        )];
        cases.extend(pull_request_change_routes("s1"));
        for (method, uri, body) in cases {
            let (_tmp, app) = router_with_seeded_session_prepared("s1", |engine, dir| {
                engine.github_integration_enabled = true;
                engine.gh_status = dux_core::model::GhStatus::Available;
                // The actor's global workers re-probe gh at startup; on a
                // runner with no gh binary that probe would overwrite the
                // Available above and the gh gate would answer before the
                // busy guard (a 400-vs-409 flake). The stand-in makes the
                // probe itself report a serving gh, deterministically.
                engine.gh_probe.program =
                    dux_core::gh::probe_test_support::stand_in_gh_serving(dir, &["github.com"])
                        .into();
                engine.mark_in_flight(dux_core::engine::InFlightKey::PrAttach("s1".to_string()));
            });
            let resp = send_json(&app, method, &uri, Some(body)).await;
            assert_eq!(
                resp.status(),
                StatusCode::CONFLICT,
                "{method} {uri} must refuse while an attach is resolving"
            );
            let bytes = to_bytes(resp.into_body(), usize::MAX).await.unwrap();
            let msg = String::from_utf8_lossy(&bytes);
            assert!(
                msg.contains(dux_core::engine::PR_ATTACH_IN_FLIGHT_MARKER),
                "the body must say why, got: {msg}"
            );
        }
    }

    /// The busy guard sits behind the existence check, so an unknown id is
    /// still the truthful 404 on all three routes rather than a 409.
    #[tokio::test]
    async fn the_pull_request_routes_still_404_for_an_unknown_session_while_an_attach_is_resolving()
    {
        let mut cases = vec![(
            "POST",
            "/api/v1/sessions/ghost/pull-requests".to_string(),
            serde_json::json!({ "pr": "#12" }),
        )];
        cases.extend(pull_request_change_routes("ghost"));
        for (method, uri, body) in cases {
            let (_tmp, app) = router_with_seeded_session_prepared("s1", |engine, dir| {
                engine.github_integration_enabled = true;
                engine.gh_status = dux_core::model::GhStatus::Available;
                // The actor's global workers re-probe gh at startup; on a
                // runner with no gh binary that probe would overwrite the
                // Available above and the gh gate would answer before the
                // busy guard (a 400-vs-409 flake). The stand-in makes the
                // probe itself report a serving gh, deterministically.
                engine.gh_probe.program =
                    dux_core::gh::probe_test_support::stand_in_gh_serving(dir, &["github.com"])
                        .into();
                engine.mark_in_flight(dux_core::engine::InFlightKey::PrAttach("s1".to_string()));
            });
            let resp = send_json(&app, method, &uri, Some(body)).await;
            assert_eq!(
                resp.status(),
                StatusCode::NOT_FOUND,
                "{method} {uri} on a ghost id must stay a 404"
            );
            let _ = to_bytes(resp.into_body(), usize::MAX).await.unwrap();
        }
    }

    /// A CONFIRMED create (`use_existing_branch: true`) is not refused by the
    /// preflight even when the name matches an existing branch.
    #[tokio::test]
    async fn create_allows_confirmed_existing_branch_attach() {
        let (_tmp, app, project_id) = router_with_project_and_branch("feature-x");
        let resp = post_create(
            &app,
            serde_json::json!({
                "kind": "new",
                "project_id": project_id,
                "name": "feature-x",
                "use_existing_branch": true,
            }),
        )
        .await;
        assert_ne!(
            resp.status(),
            StatusCode::CONFLICT,
            "a confirmed attach must pass the preflight"
        );
        wait_for_create_to_finish(&app, resp).await;
    }

    async fn send_json_read(
        router: axum::Router,
        method: &'static str,
        uri: &'static str,
        body: &'static str,
    ) -> (StatusCode, axum::http::HeaderMap, serde_json::Value) {
        let mut builder = axum::http::Request::builder().method(method).uri(uri);
        if !body.is_empty() {
            builder = builder.header("content-type", "application/json");
        }
        let resp = router
            .oneshot(builder.body(axum::body::Body::from(body)).unwrap())
            .await
            .unwrap();
        let status = resp.status();
        let headers = resp.headers().clone();
        let bytes = axum::body::to_bytes(resp.into_body(), usize::MAX)
            .await
            .unwrap();
        let json = serde_json::from_slice(&bytes).unwrap_or_else(|err| {
            panic!(
                "expected JSON answer from {method} {uri} ({status}), got {:?}: {err}",
                String::from_utf8_lossy(&bytes)
            )
        });
        (status, headers, json)
    }

    fn header_str<'a>(headers: &'a axum::http::HeaderMap, name: &str) -> Option<&'a str> {
        headers.get(name).and_then(|v| v.to_str().ok())
    }

    #[tokio::test]
    async fn standalone_folder_reads_answer_by_scheme() {
        let tmp = dux_core::test_scratch::ScratchDir::new();
        let mut engine = crate::test_support::unstarted_test_engine(tmp.path());
        engine
            .sessions
            .push(crate::test_support::sample_agent("s1"));
        let handle = crate::test_support::spawn_test_engine(engine, &tmp);
        let app = crate::server::router(handle);

        let (status, headers, body) =
            send_json_read(app.clone(), "GET", "/api/v1/sessions/s1/folder-files", "").await;
        assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY, "{body}");
        assert_eq!(
            header_str(&headers, dux_core::answer::REASON_HEADER),
            Some("refused")
        );
        assert_eq!(body["error"], "refused");

        let (status, headers, body) = send_json_read(
            app,
            "GET",
            "/api/v1/standalone-agents/new-folder?name=..",
            "",
        )
        .await;
        assert_eq!(status, StatusCode::BAD_REQUEST, "{body}");
        assert_eq!(
            header_str(&headers, dux_core::answer::REASON_HEADER),
            Some("invalid")
        );
        assert_eq!(
            header_str(&headers, dux_core::client::stated::FIELD_HEADER),
            Some("name")
        );
        assert_eq!(body["error"], "invalid");
        assert_eq!(
            body["message"],
            dux_core::git::invalid_agent_name_refusal("..").plain(),
            "{body}"
        );
        assert!(
            body["segments"].as_array().is_some_and(
                |segs| segs.contains(&serde_json::json!({ "name": "..", "quoted": false }))
            ),
            "{body}"
        );
    }

    fn gh_app(
        tmp: &dux_core::test_scratch::ScratchDir,
        integration: dux_core::engine::GithubIntegration,
        status: dux_core::model::GhStatus,
        script: Option<&str>,
    ) -> axum::Router {
        let mut engine = crate::test_support::unstarted_test_engine(tmp.path());
        engine.github_integration_enabled =
            integration == dux_core::engine::GithubIntegration::Enabled;
        engine.gh_status = status;
        if let Some(body) = script {
            use std::os::unix::fs::PermissionsExt;
            let bin = tmp.path().join("fake-gh");
            std::fs::write(&bin, body).unwrap();
            std::fs::set_permissions(&bin, std::fs::Permissions::from_mode(0o755)).unwrap();
            engine.gh_probe.program = bin.into_os_string();
        }
        let handle = crate::test_support::spawn_test_engine(engine, tmp);
        crate::server::router(handle)
    }

    async fn assert_pr_lookup_gate(
        app: axum::Router,
        want_status: StatusCode,
        want_reason: &str,
        want_snippet: &str,
        want_chip: Option<&str>,
    ) {
        let resolve_body = r#"{"reference":"https://github.com/acme/widget/pull/1"}"#;
        let dest_body = r#"{"path":"/tmp/dest","host":"github.com","owner_repo":"acme/widget"}"#;
        for (uri, payload) in [
            ("/api/v1/pull-requests/resolve", resolve_body),
            ("/api/v1/pull-requests/clone-destination", dest_body),
        ] {
            let (status, headers, body) = send_json_read(app.clone(), "POST", uri, payload).await;
            assert_eq!(status, want_status, "{uri}: {body}");
            assert_eq!(
                header_str(&headers, dux_core::answer::REASON_HEADER),
                Some(want_reason),
                "{uri}: {body}"
            );
            assert_eq!(body["error"], want_reason, "{uri}: {body}");
            let msg = body["message"].as_str().unwrap();
            assert!(
                msg.chars().next().is_some_and(char::is_uppercase)
                    && msg.ends_with('.')
                    && msg.contains(want_snippet),
                "{uri}: {body}"
            );
            if let Some(chip) = want_chip {
                assert!(
                    body["segments"]
                        .as_array()
                        .is_some_and(|segs| segs.iter().any(|s| s["name"] == chip)),
                    "{uri}: {body}"
                );
            }
        }
    }

    #[tokio::test]
    async fn pull_request_reads_answer_by_scheme() {
        use dux_core::engine::GithubIntegration::{Disabled, Enabled};
        use dux_core::model::GhStatus;

        let tmp_off = dux_core::test_scratch::ScratchDir::new();
        assert_pr_lookup_gate(
            gh_app(&tmp_off, Disabled, GhStatus::NotInstalled, None),
            StatusCode::UNPROCESSABLE_ENTITY,
            "refused",
            "GitHub integration",
            None,
        )
        .await;

        let tmp_missing = dux_core::test_scratch::ScratchDir::new();
        assert_pr_lookup_gate(
            gh_app(&tmp_missing, Enabled, GhStatus::NotInstalled, None),
            StatusCode::UNPROCESSABLE_ENTITY,
            "refused",
            "Install",
            Some("gh"),
        )
        .await;

        let tmp_unauth = dux_core::test_scratch::ScratchDir::new();
        assert_pr_lookup_gate(
            gh_app(
                &tmp_unauth,
                Enabled,
                GhStatus::NotAuthenticated,
                Some("#!/bin/sh\necho 'You are not logged into any GitHub hosts.' >&2\nexit 1\n"),
            ),
            StatusCode::UNPROCESSABLE_ENTITY,
            "refused",
            "Sign in",
            Some("gh auth login"),
        )
        .await;

        let tmp_unreach = dux_core::test_scratch::ScratchDir::new();
        assert_pr_lookup_gate(
            gh_app(
                &tmp_unreach,
                Enabled,
                GhStatus::Unreachable,
                Some("#!/bin/sh\necho 'HTTP 503 Service Unavailable' >&2\nexit 1\n"),
            ),
            StatusCode::SERVICE_UNAVAILABLE,
            "unavailable",
            "try again",
            Some("gh"),
        )
        .await;
    }

    #[tokio::test]
    async fn pull_request_reads_reject_malformed_requests_with_invalid() {
        let (_tmp, app) = router_no_auth();
        let (status, headers, body) =
            send_json_read(app.clone(), "POST", "/api/v1/pull-requests/resolve", "{bad").await;
        assert_eq!(status, StatusCode::BAD_REQUEST, "{body}");
        assert_eq!(
            header_str(&headers, dux_core::answer::REASON_HEADER),
            Some("invalid")
        );

        let (status, headers, body) = send_json_read(
            app.clone(),
            "POST",
            "/api/v1/pull-requests/clone-destination",
            r#"{"path":"  ","host":"github.com","owner_repo":"acme/widget"}"#,
        )
        .await;
        assert_eq!(status, StatusCode::BAD_REQUEST, "{body}");
        assert_eq!(
            header_str(&headers, dux_core::answer::REASON_HEADER),
            Some("invalid")
        );
        assert_eq!(
            header_str(&headers, dux_core::client::stated::FIELD_HEADER),
            Some("path")
        );

        let (status, headers, body) = send_json_read(
            app,
            "POST",
            "/api/v1/pull-requests/clone-destination",
            "{bad",
        )
        .await;
        assert_eq!(status, StatusCode::BAD_REQUEST, "{body}");
        assert_eq!(
            header_str(&headers, dux_core::answer::REASON_HEADER),
            Some("invalid")
        );
    }

    #[tokio::test]
    async fn delete_session_bad_body_pin_and_oversize_carry_a_dux_reason() {
        use axum::body::Body;
        let (_tmp, app) = crate::test_support::router_no_auth();

        let bad_json = app
            .clone()
            .oneshot(
                Request::builder()
                    .method("DELETE")
                    .uri("/api/v1/sessions/s1")
                    .header("content-type", "application/json")
                    .body(Body::from("{bad"))
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(bad_json.status(), StatusCode::BAD_REQUEST);
        assert_eq!(
            header_str(bad_json.headers(), dux_core::answer::REASON_HEADER),
            Some("invalid")
        );
        let body: serde_json::Value =
            serde_json::from_slice(&to_bytes(bad_json.into_body(), usize::MAX).await.unwrap())
                .unwrap();
        assert_eq!(body["error"], "invalid");

        let bad_pin = app
            .clone()
            .oneshot(
                Request::builder()
                    .method("DELETE")
                    .uri("/api/v1/sessions/s1")
                    .header("content-type", "application/json")
                    .body(Body::from(
                        r#"{"branches":{"current":{"name":"feat","commit":"not-a-sha","delete":true}}}"#,
                    ))
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(bad_pin.status(), StatusCode::BAD_REQUEST);
        assert_eq!(
            header_str(bad_pin.headers(), dux_core::answer::REASON_HEADER),
            Some("invalid")
        );
        let body: serde_json::Value =
            serde_json::from_slice(&to_bytes(bad_pin.into_body(), usize::MAX).await.unwrap())
                .unwrap();
        assert_eq!(body["error"], "invalid");

        let oversize = app
            .oneshot(
                Request::builder()
                    .method("DELETE")
                    .uri("/api/v1/sessions/s1")
                    .header("content-type", "application/json")
                    .body(Body::from(vec![b' '; super::DELETE_BODY_LIMIT + 1]))
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(oversize.status(), StatusCode::PAYLOAD_TOO_LARGE);
        assert_eq!(
            header_str(oversize.headers(), dux_core::answer::REASON_HEADER),
            Some("too-large")
        );
        let body: serde_json::Value =
            serde_json::from_slice(&to_bytes(oversize.into_body(), usize::MAX).await.unwrap())
                .unwrap();
        assert_eq!(body["error"], "too-large");
    }
}
