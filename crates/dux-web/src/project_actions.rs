//! REST write verbs for projects: each handler derives a [`StatusScope`] from
//! `X-Connection-Id` and dispatches the matching [`WireCommand`] to the engine.
//! An add never waits for its work: it answers `201` when its record ended
//! succeeded at dispatch and `202` with that record otherwise; a refusal or a
//! rolled-back add answers its reason.

use std::collections::BTreeMap;

use axum::{
    Json, Router,
    extract::State,
    http::{HeaderMap, StatusCode, header},
    response::{IntoResponse, Response},
    routing::{patch, post, put},
};
use serde::{Deserialize, Serialize};

use dux_core::answer::Reason;
use dux_core::client::stated::project_no_answer_sentence;
use dux_core::operations::{OperationKind, OperationState};
use dux_core::wire::WireCommand;

use crate::answer::Answer;
use crate::engine_actor::{ProjectSaveFailure, WireFailure};
use crate::rest_common::{
    Claimed, DuxJson, DuxPath as Path, DuxQuery, ForceConnectedQuery, KeyClaim, OperationQuery,
    blockers_with_keys, delete_answer, dispatch_guarded, error_outcome, followed_change,
    id_within_bound, idempotency_key, key_outcome_unknown, key_still_taken, operation_accepted,
    refusal, require_configured_provider, scope_from_headers, settled_or_accepted, the_settings,
    unknown_project,
};
use crate::server::AppState;

/// The project-action routes; `/reorder` is registered alongside `:id`, which
/// axum prefers. The `GET` read lives in `workspace_routes`, merged per path.
pub fn routes() -> Router<AppState> {
    Router::new()
        .route("/api/v1/projects", post(add_project))
        .route("/api/v1/projects/reorder", post(reorder_projects))
        .route(
            "/api/v1/projects/{id}",
            patch(patch_project).delete(remove_project),
        )
        .route(
            "/api/v1/projects/{id}/env/{name}",
            put(set_project_env_var).delete(remove_project_env_var),
        )
        .route("/api/v1/projects/{id}/pull", post(pull_project))
        .route(
            "/api/v1/projects/{id}/checkout-default",
            post(checkout_default),
        )
        .route(
            "/api/v1/projects/{id}/base-branch",
            post(change_base_branch),
        )
}

// ── Add ──────────────────────────────────────────────────────────────────────

#[expect(
    clippy::struct_excessive_bools,
    reason = "each bool is its own optional key in the add-project request body; add_project_command resolves their precedence"
)]
#[derive(Deserialize)]
struct AddProjectBody {
    path: String,
    /// Display name; empty derives it from the path's basename.
    #[serde(default)]
    name: String,
    /// Check out the repo's default branch before registering. Only valid on a
    /// non-default branch with a known default; the engine rejects otherwise.
    #[serde(default)]
    checkout_default: bool,
    /// Create an empty initial commit before registering, so a repo with an
    /// unborn HEAD can back worktrees; a no-op on a repo with commits.
    #[serde(default)]
    create_initial_commit: bool,
    /// Adopt a plain folder: run `git init`, seed the starter `.gitignore`,
    /// commit, then register. The engine refuses a folder inside a repository.
    #[serde(default)]
    init_repo: bool,
    /// Clone this address into `path` instead of adding a folder, then start an
    /// agent there named `agent_name` (random when blank). Outranks every other flag.
    #[serde(default)]
    clone_url: Option<String>,
    #[serde(default)]
    agent_name: Option<String>,
    #[serde(default)]
    random_name: bool,
    /// Create the agent from this pull request after cloning its repository; the
    /// server builds the address, so `clone_url` is ignored. Outranks every other flag.
    #[serde(default)]
    pull_request: Option<dux_core::pr_reference::PullRequestCloneTarget>,
    /// With `pull_request`: `path` already holds a checkout, so add that folder
    /// instead of cloning. Refused without a `pull_request`.
    #[serde(default)]
    add_existing: bool,
    /// With `pull_request`: the user agreed to a review copy after a warning naming
    /// `review_copy_reason`; a command-line flag names no reason.
    #[serde(default)]
    review_copy: bool,
    #[serde(default)]
    review_copy_reason: Option<String>,
    /// The branch that warning said the copy would be made on. Without it the
    /// agreement covers the reason under any name.
    #[serde(default)]
    review_copy_branch: Option<String>,
    #[serde(default)]
    review_copy_by_flag: bool,
}

/// Pick the add command the flags ask for, as a precedence ladder:
/// `pull_request`/`add_existing`, non-empty `clone_url`, `init_repo`, then the rest.
fn add_project_command(body: AddProjectBody) -> WireCommand {
    let AddProjectBody {
        path,
        name,
        checkout_default,
        create_initial_commit,
        init_repo,
        clone_url,
        agent_name,
        random_name,
        pull_request,
        add_existing,
        review_copy,
        review_copy_reason,
        review_copy_branch,
        review_copy_by_flag,
    } = body;
    // `add_existing` without a pull request takes this path too, so the engine
    // can refuse it by name.
    if pull_request.is_some() || add_existing {
        WireCommand::CloneProject {
            url: clone_url.unwrap_or_default(),
            path,
            agent_name,
            random_name,
            pull_request,
            add_existing,
            review_copy: dux_core::clone_project::UpfrontReviewCopy {
                agreed: review_copy,
                reason: review_copy_reason,
                branch: review_copy_branch,
                by_flag: review_copy_by_flag,
            },
        }
    } else if let Some(url) = clone_url.filter(|url| !url.trim().is_empty()) {
        WireCommand::CloneProject {
            url,
            path,
            agent_name,
            random_name,
            pull_request: None,
            add_existing: false,
            review_copy: dux_core::clone_project::UpfrontReviewCopy::default(),
        }
    } else if init_repo {
        WireCommand::AddProjectInitRepo {
            path,
            name,
            checked: None,
        }
    } else if create_initial_commit {
        WireCommand::AddProjectCreateInitialCommit {
            path,
            name,
            checked: None,
        }
    } else if checkout_default {
        WireCommand::AddProjectCheckoutDefault {
            path,
            name,
            checked: None,
        }
    } else {
        WireCommand::AddProject {
            path,
            name,
            checked: None,
        }
    }
}

/// Run an add's git and filesystem checks on the blocking pool and attach what
/// they read, so the engine thread runs none; a refusal is answered by its reason.
async fn check_add_command(
    cmd: WireCommand,
    registered: Vec<String>,
) -> Result<WireCommand, crate::rest_common::RouteRejection> {
    let checked = tokio::task::spawn_blocking(move || -> anyhow::Result<WireCommand> {
        use dux_core::route_checks as checks;
        Ok(match cmd {
            WireCommand::AddProject { path, name, .. } => WireCommand::AddProject {
                checked: Some(checks::check_add_project(&path, &registered)?),
                path,
                name,
            },
            WireCommand::AddProjectCheckoutDefault { path, name, .. } => {
                WireCommand::AddProjectCheckoutDefault {
                    checked: Some(checks::check_add_project_checkout_default(
                        &path,
                        &registered,
                    )?),
                    path,
                    name,
                }
            }
            WireCommand::AddProjectCreateInitialCommit { path, name, .. } => {
                WireCommand::AddProjectCreateInitialCommit {
                    checked: Some(checks::check_add_project_create_initial_commit(
                        &path,
                        &registered,
                    )?),
                    path,
                    name,
                }
            }
            WireCommand::AddProjectInitRepo { path, name, .. } => WireCommand::AddProjectInitRepo {
                checked: Some(checks::check_add_project_init_repo(&path, &registered)?),
                path,
                name,
            },
            other => other,
        })
    })
    .await;
    match checked {
        Ok(Ok(cmd)) => Ok(cmd),
        Ok(Err(refused)) => Err(refusal(crate::engine_actor::WireError::of(&refused)).into()),
        Err(e) => Err(crate::answer::task_failed("check the folder to add", &e)
            .into_response()
            .into()),
    }
}

async fn add_project(
    State(state): State<AppState>,
    DuxQuery(operation): DuxQuery<OperationQuery>,
    headers: HeaderMap,
    DuxJson(body): DuxJson<AddProjectBody>,
) -> Response {
    // Idempotency replay: a key that already produced a still-present project
    // returns it without adding another, one whose add is still under its
    // record answers that record, and one another request is being taken
    // under now, or was taken under with its outcome lost, is in the way.
    let key = idempotency_key(&headers);
    let mut claim = match &key {
        Some(key) => loop {
            match state.idempotency.claim(key) {
                Claimed::Mine(claim) => break Some(claim),
                Claimed::Taking => return key_still_taken(),
                Claimed::Unknown => return key_outcome_unknown(),
                Claimed::Answered(previous) => {
                    if let Some(response) =
                        replay_added_project(&state, previous.clone(), &operation).await
                    {
                        return response;
                    }
                    state.idempotency.forget(key, &previous);
                }
            }
        },
        None => None,
    };

    let registered: Vec<String> = match state.engine.spine().await {
        Ok(spine) => spine.projects.into_iter().map(|p| p.path).collect(),
        Err(unanswered) => return unanswered.into_response(),
    };

    let cmd = match check_add_command(add_project_command(body), registered).await {
        Ok(cmd) => cmd,
        Err(response) => return response.into_response(),
    };

    // Every add is dispatched under its record and answered at once: a plain
    // add has finished by then, unless its config.toml write is still running;
    // a clone and the adds that run git first are still running.
    let scope = scope_from_headers(&headers, &state.connections);
    let keep_until = key
        .as_ref()
        .map(|_| std::time::Instant::now() + crate::rest_common::IDEMPOTENCY_TTL);
    if let Some(claim) = claim.as_mut() {
        claim.dispatching();
    }
    let dispatched = state
        .engine
        .apply_wire_kept(
            cmd,
            scope,
            OperationKind::ProjectAdd,
            &operation,
            keep_until,
        )
        .await;
    // An answer that says nothing was made frees the key; a lost one keeps it.
    let outcome = match dispatched {
        Ok(outcome) if outcome.not_made.is_some() => {
            if let Some(claim) = claim {
                claim.release();
            }
            return error_outcome(outcome);
        }
        Ok(outcome) => outcome,
        Err(e) => {
            if let Some(claim) = claim.filter(|_| !matches!(e, WireFailure::NoAnswer)) {
                claim.release();
            }
            return refusal(e);
        }
    };
    let record = outcome.operation.as_deref();
    let made = record
        .filter(|record| !operation.asked() && record.state == OperationState::Succeeded)
        .and_then(|record| record.created.first());
    if let Some(id) = made {
        return created_project_response(&state, id.clone(), claim).await;
    }
    if let (Some(claim), Some(record), Some(until)) = (claim, record, keep_until) {
        claim.record_operation(&record.id, until);
    }
    operation_accepted(record)
}

/// The answer to an add sent again under the key that `previous` was recorded
/// under: the record that key followed, while it runs or when the client
/// follows it, else the project it made. `None` when that is not there any
/// more, so the add runs again.
async fn replay_added_project(
    state: &AppState,
    previous: crate::rest_common::Remembered,
    operation: &OperationQuery,
) -> Option<Response> {
    let id = match previous {
        crate::rest_common::Remembered::Made(id) => id,
        crate::rest_common::Remembered::Record(previous) => {
            // Kept for as long as the key, so gone only as the key expires.
            let record = state
                .engine
                .operations()
                .view(&previous, std::time::Instant::now())?;
            if operation.asked()
                || record.state != OperationState::Succeeded
                || record.created.is_empty()
            {
                return Some(operation_accepted(&record));
            }
            record.created.first().cloned()?
        }
    };
    let spine = match state.engine.spine().await {
        Ok(spine) => spine,
        Err(unanswered) => return Some(unanswered.into_response()),
    };
    spine
        .projects
        .into_iter()
        .find(|p| p.id == id)
        .map(|project| (StatusCode::OK, Json(project)).into_response())
}

/// Build the `201 Created` response for a resolved project: record the idempotency
/// key, set `Location`, and return the project view when the spine still has it.
async fn created_project_response(
    state: &AppState,
    id: String,
    claim: Option<KeyClaim>,
) -> Response {
    if let Some(claim) = claim {
        claim.record_made(id.clone());
    }
    let location = format!("/api/v1/projects/{id}");
    let body = match state.engine.spine().await {
        Ok(spine) => match spine.projects.into_iter().find(|p| p.id == id) {
            Some(project) => Json(project).into_response(),
            None => Json(CreatedRef { id }).into_response(),
        },
        Err(_) => Json(CreatedRef { id }).into_response(),
    };
    (StatusCode::CREATED, [(header::LOCATION, location)], body).into_response()
}

#[derive(Serialize)]
struct CreatedRef {
    id: String,
}

// ── Remove / Delete ──────────────────────────────────────────────────────────

#[derive(Deserialize)]
struct RemoveProjectQuery {
    /// Also remove every agent's worktree from disk; the default keeps them, so a
    /// missing parameter never deletes user data.
    #[serde(default)]
    delete_worktrees: bool,
}

async fn remove_project(
    State(state): State<AppState>,
    Path(id): Path<String>,
    DuxQuery(q): DuxQuery<RemoveProjectQuery>,
    DuxQuery(operation): DuxQuery<OperationQuery>,
    DuxQuery(force): DuxQuery<ForceConnectedQuery>,
    client: crate::server::SocketClient,
    headers: HeaderMap,
) -> Response {
    if !id_within_bound(&id) {
        return unknown_project();
    }
    if let Err(response) = require_project(&state, &id).await {
        return *response;
    }
    let command = if q.delete_worktrees {
        WireCommand::DeleteProject { project_id: id }
    } else {
        WireCommand::RemoveProject { project_id: id }
    };
    let result = match dispatch_guarded(
        &state,
        command,
        &headers,
        OperationKind::ProjectRemove,
        &operation,
        &force,
        &client,
    )
    .await
    {
        Ok(result) => result,
        Err(refused) => return refused.into_response(),
    };
    // A removal whose config.toml write still runs is not done: its record,
    // which ends with the write, answers it.
    delete_answer(result, &operation)
}

// ── Patch (settings) ─────────────────────────────────────────────────────────

/// Tri-state per-field update: an absent field is untouched, a present `null`
/// clears it, a value sets it. `env` names only the variables to change: a
/// value sets one, `null` removes it, and the others are left as saved.
#[derive(Deserialize)]
struct PatchProjectBody {
    #[serde(default)]
    provider: Patch<String>,
    #[serde(default)]
    auto_reopen_agents: Patch<bool>,
    #[serde(default)]
    startup_command: Patch<String>,
    #[serde(default)]
    env: Option<BTreeMap<String, Option<String>>>,
}

/// One tri-state field. `Option<Option<T>>` cannot carry it: serde reads a present
/// `null` as the outer `None`; `#[serde(default)]` gives [`Patch::Untouched`].
#[derive(Debug, Default, PartialEq, Eq)]
enum Patch<T> {
    #[default]
    Untouched,
    Clear,
    Set(T),
}

impl<'de, T: Deserialize<'de>> Deserialize<'de> for Patch<T> {
    fn deserialize<D: serde::Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        Ok(match Option::<T>::deserialize(deserializer)? {
            None => Self::Clear,
            Some(value) => Self::Set(value),
        })
    }
}

impl<T> Patch<T> {
    /// Whether the body named this field at all.
    fn sent(&self) -> bool {
        !matches!(self, Self::Untouched)
    }

    /// The value the command carries for a sent field: `None` clears it.
    fn into_value(self) -> Option<T> {
        match self {
            Self::Set(value) => Some(value),
            Self::Untouched | Self::Clear => None,
        }
    }
}

async fn patch_project(
    State(state): State<AppState>,
    Path(id): Path<String>,
    headers: HeaderMap,
    DuxJson(body): DuxJson<PatchProjectBody>,
) -> Response {
    if !id_within_bound(&id) {
        return unknown_project();
    }
    if let Err(response) = require_project(&state, &id).await {
        return *response;
    }
    let scope = scope_from_headers(&headers, &state.connections);

    let checked_provider = match &body.provider {
        Patch::Set(provider) => Some(provider.clone()),
        Patch::Untouched | Patch::Clear => None,
    };

    // Each field is its own save on the project-persistence worker and is written
    // before the next is sent; a failure stops the rest and names what was saved.
    // Each step is its words for the browser, its body field, and its command.
    let mut steps: Vec<(&'static str, dux_core::answer::DonePart, WireCommand)> = Vec::new();
    if body.provider.sent() {
        steps.push((
            "default provider",
            dux_core::answer::DonePart::Provider,
            WireCommand::UpdateProjectProvider {
                project_id: id.clone(),
                provider: body.provider.into_value(),
            },
        ));
    }
    if body.auto_reopen_agents.sent() {
        steps.push((
            "auto-reopen setting",
            dux_core::answer::DonePart::AutoReopenAgents,
            WireCommand::UpdateProjectAutoReopen {
                project_id: id.clone(),
                auto_reopen_agents: body.auto_reopen_agents.into_value(),
            },
        ));
    }
    if body.startup_command.sent() {
        steps.push((
            "startup command",
            dux_core::answer::DonePart::StartupCommand,
            WireCommand::UpdateProjectStartupCommand {
                project_id: id.clone(),
                startup_command: body.startup_command.into_value(),
            },
        ));
    }
    if let Some(changes) = body.env {
        steps.push((
            "environment",
            dux_core::answer::DonePart::Env,
            WireCommand::ChangeProjectEnv {
                project_id: id.clone(),
                changes,
            },
        ));
    }

    let settings: Vec<&'static str> = steps.iter().map(|(setting, ..)| *setting).collect();
    let fields: Vec<dux_core::answer::DonePart> =
        steps.iter().map(|(_, field, _)| *field).collect();
    let field_names: Vec<String> = fields
        .iter()
        .map(|field| field.token().to_string())
        .collect();
    if let Some(refusal) =
        unconfigured_provider_refusal(&state, checked_provider.as_deref(), &settings, &field_names)
            .await
    {
        return refusal;
    }
    // The environment is checked before any field is saved, so a variable the
    // save would refuse leaves every field of this PATCH unwritten.
    if let Some(refused) = refused_env_step(&steps, &settings, &field_names) {
        return refused;
    }
    for (index, (.., command)) in steps.into_iter().enumerate() {
        if let Err(failure) = state
            .engine
            .save_project_setting(command, scope.clone())
            .await
        {
            return stopped_at(
                state.engine.operations(),
                failure,
                index,
                &settings,
                &fields,
            );
        }
    }

    StatusCode::OK.into_response()
}

/// The refusal of a PATCH whose provider is not configured, naming the other
/// fields as never tried; `None` when it sent none or it is configured.
async fn unconfigured_provider_refusal(
    state: &AppState,
    checked_provider: Option<&str>,
    settings: &[&'static str],
    fields: &[String],
) -> Option<Response> {
    let provider = checked_provider?;
    let index = fields
        .iter()
        .position(|field| field == "provider")
        .expect("a sent provider is a step");
    let others: Vec<&str> = settings
        .iter()
        .enumerate()
        .filter(|(other, _)| *other != index)
        .map(|(_, setting)| *setting)
        .collect();
    let not_tried: Vec<String> = fields
        .iter()
        .enumerate()
        .filter(|(other, _)| *other != index)
        .map(|(_, field)| field.clone())
        .collect();
    require_configured_provider(
        &state.engine,
        provider,
        Reason::Refused,
        not_tried,
        the_settings(&others).as_deref(),
    )
    .await
    .err()
    .map(|rejection| rejection.into_response())
}

/// The refusal of a PATCH whose environment step sets a variable the save
/// would refuse, naming every other field as not tried; `None` when it sets none.
fn refused_env_step(
    steps: &[(&'static str, dux_core::answer::DonePart, WireCommand)],
    settings: &[&'static str],
    fields: &[String],
) -> Option<Response> {
    let (index, error) =
        steps
            .iter()
            .enumerate()
            .find_map(|(index, (.., command))| match command {
                WireCommand::ChangeProjectEnv { changes, .. } => {
                    dux_core::wire::check_project_env_changes(changes)
                        .err()
                        .map(|error| (index, error))
                }
                _ => None,
            })?;
    let others: Vec<&str> = settings
        .iter()
        .enumerate()
        .filter(|(other, _)| *other != index)
        .map(|(_, setting)| *setting)
        .collect();
    let not_tried: Vec<String> = fields
        .iter()
        .enumerate()
        .filter(|(other, _)| *other != index)
        .map(|(_, field)| field.clone())
        .collect();
    let reason = dux_core::answer::reason_of(&error).reason;
    let message = with_the_other_fields(error.to_string(), &[], &others);
    Some(
        Answer::new(reason, message)
            .field(fields[index].clone())
            .not_tried(not_tried)
            .into_response(),
    )
}

/// What a project setting's save that did not wholly succeed answers with.
struct SaveStopped {
    /// Why it failed; `None` for a save accepted while its config.toml write
    /// still runs.
    reason: Option<Reason>,
    message: String,
    /// The parts `message` was built from, when it names things.
    segments: Option<Vec<dux_core::prose::ProseSegment>>,
    /// What kind of thing the reason is about, when it names one.
    subject: Option<dux_core::answer::Subject>,
    /// The operation record that ends with the write still running, or the one
    /// in the way of a refused change.
    operation: Option<String>,
    /// Who is attached to what a refused change would end.
    attached: Option<Vec<dux_core::attachments::Blocker>>,
}

/// Whether a request had applied an earlier field before the one that stopped.
#[derive(Clone, Copy, PartialEq, Eq)]
enum PartsSaved {
    None,
    Earlier,
}

/// What a project setting's failed save answers with: the reason and its
/// sentence, or, for a save accepted while its config.toml write still runs,
/// no reason, its sentence and the operation record that ends with the write.
fn save_failure(
    failure: ProjectSaveFailure,
    setting: &str,
    parts_saved: PartsSaved,
) -> SaveStopped {
    let failed = |reason: Reason, message: String| SaveStopped {
        reason: Some(reason),
        message,
        segments: None,
        subject: None,
        operation: None,
        attached: None,
    };
    let refused = |error: crate::engine_actor::WireError| SaveStopped {
        reason: Some(error.reason),
        message: error.message,
        segments: error.segments.map(Vec::from),
        subject: error.subject,
        operation: error.operation,
        attached: error.attached,
    };
    match failure {
        ProjectSaveFailure::NotSaved(error) | ProjectSaveFailure::InTheWay(error) => refused(error),
        ProjectSaveFailure::NotWritten(error) => failed(Reason::Failed, error),
        ProjectSaveFailure::HalfSaved(error) => failed(Reason::HalfSaved, error),
        // Accepted, not failed: the busy toast it raised gets the outcome, and the
        // record it names ends with it.
        ProjectSaveFailure::StillWriting {
            sentence,
            segments,
            operation,
        } => SaveStopped {
            reason: None,
            message: sentence,
            segments,
            subject: None,
            operation,
            attached: None,
        },
        ProjectSaveFailure::NoAnswer => {
            failed(Reason::NoAnswer, project_no_answer_sentence(setting))
        }
        ProjectSaveFailure::NotSent => failed(
            Reason::NotSent,
            if parts_saved == PartsSaved::Earlier {
                crate::answer::not_sent_after_saved_sentence()
            } else {
                crate::answer::not_sent_sentence()
            },
        ),
    }
}

/// The answer of a project setting's save that did not wholly succeed, for
/// `field`, with the fields saved before it and the ones never tried, which
/// `closing` names after the failure's sentence. A save whose config.toml
/// write still runs is accepted with the record that ends with the write,
/// found in `operations`, as a configuration route answers it; that record
/// says the save's sentence while it runs, and `closing` after its end.
fn save_answer(
    operations: &dux_core::operations::Operations,
    stopped: SaveStopped,
    closing: &str,
    field: String,
    done: Vec<dux_core::answer::DonePart>,
    not_tried: Vec<String>,
) -> Response {
    let SaveStopped {
        reason,
        mut message,
        segments,
        subject,
        operation,
        attached,
    } = stopped;
    let full_stop = !closing.is_empty() && !message.ends_with(['.', '!', '?']);
    if full_stop {
        message.push('.');
    }
    message.push_str(closing);
    let initial_closing = if full_stop {
        format!(".{closing}")
    } else {
        closing.to_string()
    };
    let segments = segments.map(|segments| {
        if initial_closing.is_empty() {
            return segments;
        }
        dux_core::prose::Prose::from_segments(segments)
            .text(&initial_closing)
            .into_segments()
    });
    if let Some(reason) = reason {
        let mut answer = Answer::new(reason, message);
        if let Some(segments) = segments {
            answer = answer.segments(segments);
        }
        if let Some(subject) = subject {
            answer = answer.subject(subject);
        }
        if let Some(operation) = operation {
            answer = answer.operation(operation);
        }
        if let Some(attached) = attached {
            answer = answer.data("blockers", blockers_with_keys(&attached));
        }
        return answer
            .field(field)
            .done(done)
            .not_tried(not_tried)
            .into_response();
    }
    let record = operation.and_then(|key| {
        operations.say_with_closing(&key, &message, segments.as_deref(), closing);
        operations.peek(&key, std::time::Instant::now())
    });
    let mut response = operation_accepted(record.as_ref());
    let stated = [
        (dux_core::client::stated::FIELD_HEADER, Some(field)),
        (
            dux_core::client::stated::DONE_HEADER,
            (!done.is_empty()).then(|| {
                done.iter()
                    .map(|part| part.token())
                    .collect::<Vec<_>>()
                    .join(",")
            }),
        ),
        (
            dux_core::client::stated::NOT_TRIED_HEADER,
            (!not_tried.is_empty()).then(|| not_tried.join(",")),
        ),
    ];
    for (name, value) in stated {
        if let Some(value) = value.and_then(|value| axum::http::HeaderValue::from_str(&value).ok())
        {
            response.headers_mut().insert(name, value);
        }
    }
    response
}

/// The answer of a PATCH that stopped at field `index`, as words in `settings`
/// and as body fields in `fields`.
fn stopped_at(
    operations: &dux_core::operations::Operations,
    failure: ProjectSaveFailure,
    index: usize,
    settings: &[&str],
    fields: &[dux_core::answer::DonePart],
) -> Response {
    let stopped = save_failure(
        failure,
        settings[index],
        if index > 0 {
            PartsSaved::Earlier
        } else {
            PartsSaved::None
        },
    );
    let others = the_other_fields(&settings[..index], &settings[index + 1..]);
    save_answer(
        operations,
        stopped,
        &others,
        fields[index].token().to_string(),
        fields[..index].to_vec(),
        fields[index + 1..]
            .iter()
            .map(|field| field.token().to_string())
            .collect(),
    )
}

#[derive(Deserialize)]
struct SetProjectEnvVarBody {
    value: String,
}

/// `PUT /api/v1/projects/{id}/env/{name}`: set one variable, merged into the
/// saved ones by the save. Answers `200` once saved, and `400 invalid` naming `env`
/// for a name or value dux will not take; the value is never echoed.
async fn set_project_env_var(
    State(state): State<AppState>,
    Path((id, name)): Path<(String, String)>,
    headers: HeaderMap,
    DuxJson(body): DuxJson<SetProjectEnvVarBody>,
) -> Response {
    change_project_env_var(&state, &headers, id, name, Some(body.value)).await
}

/// `DELETE /api/v1/projects/{id}/env/{name}`: remove one variable; one the
/// project does not set is already gone, so it answers `200` too, never 404
/// `unknown`/`env-var`: what was asked for holds, for a person and a script alike.
async fn remove_project_env_var(
    State(state): State<AppState>,
    Path((id, name)): Path<(String, String)>,
    headers: HeaderMap,
) -> Response {
    change_project_env_var(&state, &headers, id, name, None).await
}

async fn change_project_env_var(
    state: &AppState,
    headers: &HeaderMap,
    id: String,
    name: String,
    value: Option<String>,
) -> Response {
    if !id_within_bound(&id) {
        return unknown_project();
    }
    if let Err(response) = require_project(state, &id).await {
        return *response;
    }
    let changes = BTreeMap::from([(name, value)]);
    if let Err(error) = dux_core::wire::check_project_env_changes(&changes) {
        let reason = dux_core::answer::reason_of(&error).reason;
        return Answer::new(reason, error.to_string())
            .field("env".to_string())
            .into_response();
    }
    let command = WireCommand::ChangeProjectEnv {
        project_id: id,
        changes,
    };
    let scope = scope_from_headers(headers, &state.connections);
    match state.engine.save_project_setting(command, scope).await {
        Ok(()) => StatusCode::OK.into_response(),
        Err(failure) => save_answer(
            state.engine.operations(),
            save_failure(failure, "environment", PartsSaved::None),
            "",
            "env".to_string(),
            Vec::new(),
            Vec::new(),
        ),
    }
}

/// A field's failure, followed by the fields the same PATCH saved before it
/// and the ones after it that it never tried.
fn with_the_other_fields(mut error: String, saved: &[&str], not_attempted: &[&str]) -> String {
    if !error.is_empty() && !error.ends_with(['.', '!', '?']) {
        error.push('.');
    }
    error + &the_other_fields(saved, not_attempted)
}

/// What [`with_the_other_fields`] adds after the failure: empty, or a space
/// and the sentences naming the fields saved before it and never tried.
fn the_other_fields(saved: &[&str], not_attempted: &[&str]) -> String {
    let saved = the_settings(saved).map(|saved| format!(" Already saved before that: {saved}."));
    let not_attempted = the_settings(not_attempted)
        .map(|not_attempted| format!(" Not attempted: {not_attempted}."));
    saved.into_iter().chain(not_attempted).collect()
}

// ── Reorder ──────────────────────────────────────────────────────────────────

#[derive(Deserialize)]
struct ReorderBody {
    project_ids: Vec<String>,
    /// The order the caller read; when present, a changed list answers 409.
    #[serde(default)]
    expected_project_ids: Option<Vec<String>>,
}

async fn reorder_projects(
    State(state): State<AppState>,
    DuxQuery(operation): DuxQuery<OperationQuery>,
    headers: HeaderMap,
    DuxJson(body): DuxJson<ReorderBody>,
) -> Response {
    let command = WireCommand::ReorderProjects {
        project_ids: body.project_ids,
        expected_project_ids: body.expected_project_ids,
    };
    let scope = scope_from_headers(&headers, &state.connections);
    if operation.asked() {
        return match state
            .engine
            .apply_wire_asked(command, scope, OperationKind::ProjectMove)
            .await
        {
            Ok(outcome) => operation_accepted(outcome.operation.as_deref()),
            Err(e) => refusal(e),
        };
    }
    match state.engine.apply_wire_scoped(command, scope).await {
        Ok(_) => StatusCode::OK.into_response(),
        Err(e) => refusal(e),
    }
}

// ── Pull / checkout-default ──────────────────────────────────────────────────

/// `POST /api/v1/projects/{id}/pull`: answered as [`project_folder_action`] answers it.
async fn pull_project(
    State(state): State<AppState>,
    Path(id): Path<String>,
    DuxQuery(operation): DuxQuery<OperationQuery>,
    headers: HeaderMap,
) -> Response {
    project_folder_action(
        &state,
        &headers,
        &operation,
        id,
        |project_id| WireCommand::PullProject { project_id },
        OperationKind::ProjectPull,
    )
    .await
}

/// `POST /api/v1/projects/{id}/checkout-default`: answered as
/// [`project_folder_action`] answers it.
async fn checkout_default(
    State(state): State<AppState>,
    Path(id): Path<String>,
    DuxQuery(operation): DuxQuery<OperationQuery>,
    headers: HeaderMap,
) -> Response {
    project_folder_action(
        &state,
        &headers,
        &operation,
        id,
        |project_id| WireCommand::CheckoutProjectDefaultBranch { project_id },
        OperationKind::ProjectCheckoutDefault,
    )
    .await
}

/// A git action on project `id`'s folder, dispatched under a record of `kind`:
/// `200` when the record ended succeeded at dispatch and the client did not ask
/// to follow it, else `202` with the record; `404` for an unknown project,
/// `409 in-the-way` while another action holds the folder, and a refusal by its
/// reason.
async fn project_folder_action(
    state: &AppState,
    headers: &HeaderMap,
    operation: &OperationQuery,
    id: String,
    command: impl FnOnce(String) -> WireCommand,
    kind: OperationKind,
) -> Response {
    if !id_within_bound(&id) {
        return unknown_project();
    }
    if let Err(response) = require_project(state, &id).await {
        return *response;
    }
    let scope = scope_from_headers(headers, &state.connections);
    let dispatched = if operation.asked() {
        state
            .engine
            .apply_wire_asked(command(id), scope, kind)
            .await
    } else {
        state
            .engine
            .apply_wire_recorded(command(id), scope, kind)
            .await
    };
    match dispatched {
        // Declined because the folder is busy: nothing ran, so the answer is
        // the refusal and the record opened for it goes.
        Ok(outcome) if outcome.not_made.is_some() => {
            if let Some(record) = &outcome.operation_id {
                state.engine.operations().discard(record);
            }
            error_outcome(outcome)
        }
        Ok(outcome) if operation.asked() => operation_accepted(outcome.operation.as_deref()),
        Ok(outcome) => settled_or_accepted(outcome.operation.as_deref(), |_| {
            StatusCode::OK.into_response()
        }),
        Err(e) => refusal(e),
    }
}

/// Upper bound on a posted branch name before it reaches the engine. The real
/// limit is the filesystem's; this only keeps an absurd body out of a toast.
const MAX_BRANCH_LEN: usize = 1024;

/// `POST /api/v1/projects/{id}/base-branch` body: the branch to switch the
/// project folder to and make its base, as `GET .../branches` named it.
#[derive(Deserialize)]
struct ChangeBaseBranchBody {
    branch: String,
}

/// "Change base branch": answers `200` when its record ended succeeded at
/// dispatch, `202` with the record the checkout's final ends while it runs or
/// when the client follows it (`?operation=1`), `400` for an over-long branch,
/// `404` for an unknown project, and a refusal by its reason.
async fn change_base_branch(
    State(state): State<AppState>,
    Path(id): Path<String>,
    DuxQuery(operation): DuxQuery<OperationQuery>,
    DuxQuery(force_connected): DuxQuery<ForceConnectedQuery>,
    client: crate::server::SocketClient,
    headers: HeaderMap,
    DuxJson(body): DuxJson<ChangeBaseBranchBody>,
) -> Response {
    if !id_within_bound(&id) {
        return unknown_project();
    }
    if body.branch.chars().count() > MAX_BRANCH_LEN {
        return Answer::new(
            Reason::Invalid,
            format!(
                "A branch name longer than {MAX_BRANCH_LEN} characters can't be a base branch. \
                 Pick a branch from the list."
            ),
        )
        .field("branch")
        .into_response();
    }
    if let Err(response) = require_project(&state, &id).await {
        return *response;
    }
    let command = WireCommand::ChangeProjectBaseBranch {
        project_id: id,
        branch: body.branch,
    };
    if operation.asked() {
        return followed_change(
            &state,
            command,
            &headers,
            OperationKind::ProjectSetBase,
            &operation,
            &force_connected,
            &client,
        )
        .await;
    }
    match dispatch_guarded(
        &state,
        command,
        &headers,
        OperationKind::ProjectSetBase,
        &operation,
        &force_connected,
        &client,
    )
    .await
    {
        Ok(Ok(guarded)) => {
            settled_or_accepted(guarded.record.as_ref(), |_| StatusCode::OK.into_response())
        }
        Ok(Err(failure)) => refusal(failure),
        Err(refused) => refused.into_response(),
    }
}

// ── Helpers ──────────────────────────────────────────────────────────────────

/// Nothing when project `id` exists; else the 404 for an unknown project, or the
/// 503 for an engine that could not say.
async fn require_project(state: &AppState, id: &str) -> Result<(), Box<Response>> {
    match state.engine.spine().await {
        Ok(spine) if spine.projects.iter().any(|p| p.id == id) => Ok(()),
        Ok(_) => Err(Box::new(unknown_project())),
        Err(unanswered) => Err(Box::new(unanswered.into_response())),
    }
}

#[cfg(test)]
mod tests {
    use axum::body::Body;
    use axum::http::Request;
    use std::path::Path;
    use tower::ServiceExt;

    use crate::test_support::router_no_auth;

    /// A project save the engine refused answers with everything the refusal
    /// carried: its reason and status, its subject, the record in the way, the
    /// field it stopped at, and the names in its sentence.
    #[tokio::test]
    async fn a_refused_project_save_keeps_what_the_refusal_carried() {
        use dux_core::answer::{Reason, Subject};
        use dux_core::prose::Prose;

        let sentence = "The project p1 is not there; it may have been removed.";
        let prose = Prose::new()
            .text("The project ")
            .name("p1")
            .text(" is not there; it may have been removed.");
        let failure =
            crate::engine_actor::ProjectSaveFailure::NotSaved(crate::engine_actor::WireError {
                message: sentence.to_string(),
                segments: Some(prose.into_segments().into_boxed_slice()),
                reason: Reason::Unknown,
                subject: Some(Subject::Project),
                field: None,
                operation: Some("op-7".to_string()),
                attached: None,
            });

        let response = super::stopped_at(
            &dux_core::operations::Operations::default(),
            failure,
            1,
            &["default provider", "startup command"],
            &[
                dux_core::answer::DonePart::Provider,
                dux_core::answer::DonePart::StartupCommand,
            ],
        );

        assert_eq!(response.status(), axum::http::StatusCode::NOT_FOUND);
        assert_eq!(
            response.headers()[dux_core::answer::REASON_HEADER],
            "unknown"
        );
        assert_eq!(
            response.headers()[dux_core::answer::SUBJECT_HEADER],
            "project"
        );
        assert_eq!(
            response.headers()[dux_core::client::stated::OPERATION_HEADER],
            "op-7"
        );
        assert_eq!(
            response.headers()[dux_core::client::stated::FIELD_HEADER],
            "startup_command"
        );
        assert_eq!(
            response.headers()[dux_core::client::stated::DONE_HEADER],
            "provider"
        );
        let body = json_body(response).await;
        assert_eq!(body["error"], "unknown");
        assert_eq!(
            body["message"],
            "The project p1 is not there; it may have been removed. Already saved before that: \
             the default provider."
        );
        assert_eq!(body["segments"][1]["name"], "p1", "{body}");
    }

    /// A project save that never reached the engine after a field was saved
    /// says what happened to the rest, never that nothing was changed.
    #[tokio::test]
    async fn a_stop_after_a_saved_field_says_the_rest_was_not_changed() {
        let response = super::stopped_at(
            &dux_core::operations::Operations::default(),
            crate::engine_actor::ProjectSaveFailure::NotSent,
            1,
            &["default provider", "startup command"],
            &[
                dux_core::answer::DonePart::Provider,
                dux_core::answer::DonePart::StartupCommand,
            ],
        );

        assert_eq!(
            response.status(),
            axum::http::StatusCode::SERVICE_UNAVAILABLE
        );
        assert_eq!(
            response.headers()[dux_core::answer::REASON_HEADER],
            "not-sent"
        );
        assert_eq!(
            response.headers()[dux_core::client::stated::FIELD_HEADER],
            "startup_command"
        );
        assert_eq!(
            response.headers()[dux_core::client::stated::DONE_HEADER],
            "provider"
        );
        let body = json_body(response).await;
        assert_eq!(
            body["message"],
            "dux could not hand the rest of the request to its engine, so the rest was not \
             changed. Restart it, then try again. Already saved before that: the default \
             provider."
        );
    }

    /// The JSON body of `resp`.
    async fn json_body(resp: axum::response::Response) -> serde_json::Value {
        let bytes = axum::body::to_bytes(resp.into_body(), 64 * 1024)
            .await
            .unwrap();
        serde_json::from_slice(&bytes).unwrap()
    }

    /// Assert a change followed as an operation answered `202` with a
    /// `Location` naming its record, and read that record until it has an
    /// outcome.
    async fn followed_outcome(
        app: &axum::Router,
        resp: axum::response::Response,
    ) -> serde_json::Value {
        assert_eq!(resp.status(), axum::http::StatusCode::ACCEPTED);
        let location = resp
            .headers()
            .get("location")
            .unwrap()
            .to_str()
            .unwrap()
            .to_string();
        let accepted = json_body(resp).await;
        assert_eq!(
            location,
            format!("/api/v1/operations/{}", accepted["id"].as_str().unwrap())
        );
        for _ in 0..10 {
            let resp = app
                .clone()
                .oneshot(
                    Request::builder()
                        .uri(format!("{location}?wait_seconds=2"))
                        .body(Body::empty())
                        .unwrap(),
                )
                .await
                .unwrap();
            assert_eq!(resp.status(), axum::http::StatusCode::OK);
            let record = json_body(resp).await;
            if record["state"] != "running" {
                return record;
            }
        }
        panic!("the operation at {location} never finished");
    }

    /// Init a repo with `git init` but no commit (unborn HEAD).
    fn init_repo_no_commit(dir: &Path) {
        let run = |args: &[&str]| {
            let ok = dux_core::test_git::fixture_git()
                .args(args)
                .current_dir(dir)
                .output()
                .unwrap()
                .status
                .success();
            assert!(ok, "git {args:?} failed");
        };
        run(&["init", "-q", "-b", "main"]);
        run(&["config", "user.email", "t@example.com"]);
        run(&["config", "user.name", "Test"]);
    }

    /// An over-long branch is refused before anything else is looked at, with
    /// a sentence naming the limit and what to do instead.
    #[tokio::test]
    async fn an_over_long_base_branch_is_refused_with_the_limit_named() {
        let (_tmp, app) = router_no_auth();
        let branch = "b".repeat(super::MAX_BRANCH_LEN + 1);
        let resp = app
            .oneshot(
                Request::builder()
                    .method("POST")
                    .uri("/api/v1/projects/p1/base-branch")
                    .header("content-type", "application/json")
                    .body(Body::from(
                        serde_json::json!({ "branch": branch }).to_string(),
                    ))
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(resp.status(), axum::http::StatusCode::BAD_REQUEST);
        assert_eq!(resp.headers()[dux_core::answer::REASON_HEADER], "invalid");
        assert_eq!(
            resp.headers()[dux_core::client::stated::FIELD_HEADER],
            "branch"
        );
        assert_eq!(
            json_body(resp).await["message"],
            "A branch name longer than 1024 characters can't be a base branch. Pick a branch \
             from the list."
        );
    }

    /// A plain add of `path`.
    fn post_add(path: &str) -> Request<Body> {
        post_add_body(path, "false")
    }

    /// An add of `path` that creates an empty initial commit first.
    fn post_add_with_initial_commit(path: &str) -> Request<Body> {
        post_add_body(path, "true")
    }

    fn post_add_body(path: &str, create_initial_commit: &str) -> Request<Body> {
        let body = format!(
            r#"{{"path":{},"create_initial_commit":{}}}"#,
            serde_json::to_string(path).unwrap(),
            create_initial_commit
        );
        Request::builder()
            .method("POST")
            .uri("/api/v1/projects")
            .header("content-type", "application/json")
            .body(Body::from(body))
            .unwrap()
    }

    #[tokio::test]
    async fn add_with_create_initial_commit_flag_births_head_then_registers() {
        let repo = dux_core::test_scratch::ScratchDir::new();
        init_repo_no_commit(repo.path());
        let path = repo.path().to_string_lossy().to_string();
        assert!(!dux_core::git::repo_has_commits(repo.path()));

        let (_tmp, app) = router_no_auth();
        let resp = app
            .clone()
            .oneshot(post_add_with_initial_commit(&path))
            .await
            .unwrap();
        let record = followed_outcome(&app, resp).await;
        assert_eq!(
            record["state"], "succeeded",
            "add should succeed and create the project: {record}"
        );
        assert!(
            dux_core::git::repo_has_commits(repo.path()),
            "the repo must have a commit after adding with create_initial_commit=true"
        );
    }

    #[tokio::test]
    async fn plain_add_of_unborn_repo_is_rejected_without_committing() {
        // Fail closed: a plain add (no create_initial_commit flag) of a
        // commit-less repo must be rejected by the engine, not silently
        // registered, and must not fabricate a commit. Clients birth the repo
        // via the create_initial_commit flag instead.
        let repo = tempfile::tempdir().unwrap();
        init_repo_no_commit(repo.path());
        let path = repo.path().to_string_lossy().to_string();

        let (_tmp, app) = router_no_auth();
        let resp = app.oneshot(post_add(&path)).await.unwrap();
        assert_eq!(resp.status(), axum::http::StatusCode::UNPROCESSABLE_ENTITY);
        assert!(
            !dux_core::git::repo_has_commits(repo.path()),
            "a rejected plain add must not create a commit"
        );
    }

    fn post_add_init_repo(path: &str) -> Request<Body> {
        let body = format!(
            r#"{{"path":{},"init_repo":true}}"#,
            serde_json::to_string(path).unwrap()
        );
        Request::builder()
            .method("POST")
            .uri("/api/v1/projects")
            .header("content-type", "application/json")
            .body(Body::from(body))
            .unwrap()
    }

    /// One of the add body's precedence-ladder flags.
    #[derive(Clone, Copy, PartialEq, Eq)]
    enum AddFlag {
        CheckoutDefault,
        CreateInitialCommit,
        InitRepo,
    }

    /// An add body for `/repo` with exactly `flags` set.
    fn add_body(flags: &[AddFlag]) -> super::AddProjectBody {
        super::AddProjectBody {
            path: "/repo".to_string(),
            name: String::new(),
            checkout_default: flags.contains(&AddFlag::CheckoutDefault),
            create_initial_commit: flags.contains(&AddFlag::CreateInitialCommit),
            init_repo: flags.contains(&AddFlag::InitRepo),
            clone_url: None,
            agent_name: None,
            random_name: false,
            pull_request: None,
            add_existing: false,
            review_copy: false,
            review_copy_reason: None,
            review_copy_branch: None,
            review_copy_by_flag: false,
        }
    }

    /// A plain add whose config.toml write outlasts the wait is never answered
    /// as created: it is accepted with the record that ends with the write, a
    /// retry under the same key answers that record while it runs, and the
    /// record ends once the write lands.
    #[tokio::test]
    async fn a_project_add_still_being_written_is_accepted_not_created() {
        let repo = dux_core::test_scratch::ScratchDir::new();
        init_repo_with_commit(repo.path());
        let path = repo.path().to_string_lossy().to_string();
        let tmp = dux_core::test_scratch::ScratchDir::new();
        let engine = crate::test_support::unstarted_test_engine(tmp.path());
        engine
            .config_writer
            .set_eager_wait(std::time::Duration::from_millis(50));
        let config = engine.paths.config_path.clone();
        let handle = crate::test_support::spawn_test_engine(engine, &tmp);
        let app = crate::server::router(handle);
        let held = dux_core::config_write::ConfigFileLock::acquire(&config).unwrap();
        let keyed = || {
            let mut request = post_add(&path);
            request
                .headers_mut()
                .insert("idempotency-key", "still-writing-1".parse().unwrap());
            request
        };

        let resp = app.clone().oneshot(keyed()).await.unwrap();
        let retried = app.clone().oneshot(keyed()).await.unwrap();
        drop(held);
        assert_eq!(resp.status(), axum::http::StatusCode::ACCEPTED);
        let header = |resp: &axum::response::Response, name: &str| {
            resp.headers()
                .get(name)
                .map(|value| value.to_str().unwrap().to_string())
        };
        assert_eq!(header(&resp, dux_core::answer::REASON_HEADER), None);
        let record = header(&resp, dux_core::client::stated::OPERATION_HEADER).expect("a record");
        assert_eq!(
            header(&resp, "location"),
            Some(format!("/api/v1/operations/{record}"))
        );
        assert_eq!(retried.status(), axum::http::StatusCode::ACCEPTED);
        assert_eq!(
            header(&retried, dux_core::client::stated::OPERATION_HEADER).as_deref(),
            Some(record.as_str()),
            "a retry under the same key answers the same record"
        );
        let accepted = json_body(resp).await;
        assert_eq!(accepted["id"], record.as_str());
        assert_eq!(accepted["kind"], "project.add");
        assert_eq!(json_body(retried).await["id"], record.as_str());
        let ended = json_body(
            app.oneshot(
                Request::get(format!("/api/v1/operations/{record}?wait_seconds=20"))
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap(),
        )
        .await;
        assert_eq!(ended["state"], "succeeded", "{ended}");
    }

    /// A plain add whose config.toml write fails is rolled back and answered
    /// at once as dux's own failure, in the rollback's sentence, followed or not.
    #[tokio::test]
    async fn a_plain_add_rolled_back_answers_failed_at_once() {
        let repo = dux_core::test_scratch::ScratchDir::new();
        init_repo_with_commit(repo.path());
        let path = repo.path().to_string_lossy().to_string();
        let tmp = dux_core::test_scratch::ScratchDir::new();
        let mut engine = crate::test_support::unstarted_test_engine(tmp.path());
        engine.config_writer = dux_core::config_queue::ConfigWriteQueue::with_dead_writer();
        let handle = crate::test_support::spawn_test_engine(engine, &tmp);
        let app = crate::server::router(handle);
        for uri in ["/api/v1/projects", "/api/v1/projects?operation=1"] {
            let mut request = post_add(&path);
            *request.uri_mut() = uri.parse().unwrap();
            let started = std::time::Instant::now();
            let resp = app.clone().oneshot(request).await.unwrap();
            assert!(
                started.elapsed() < std::time::Duration::from_secs(5),
                "{uri} answered after {:?}",
                started.elapsed()
            );
            assert_eq!(
                resp.status(),
                axum::http::StatusCode::INTERNAL_SERVER_ERROR,
                "{uri}"
            );
            assert_eq!(resp.headers()[dux_core::answer::REASON_HEADER], "failed");
            let body = json_body(resp).await;
            assert_eq!(body["error"], "failed", "{uri}");
            assert!(
                body["message"]
                    .as_str()
                    .unwrap()
                    .contains("was rolled back"),
                "{uri}: {body}"
            );
        }
    }

    /// Pulling a project and checking out its default branch are taken and
    /// followed by a record of their own kind, asked to be followed or not.
    #[tokio::test]
    async fn a_project_pull_and_default_checkout_answer_their_records() {
        let repo = tempfile::tempdir().unwrap();
        init_repo_with_commit(repo.path());
        let path = repo
            .path()
            .canonicalize()
            .unwrap()
            .to_string_lossy()
            .to_string();
        let (_tmp, app) = router_no_auth();
        let id = add_project_and_id(&app, &path).await;
        for (action, kind) in [
            ("pull", "project.pull"),
            ("checkout-default", "project.checkout_default"),
        ] {
            for query in ["", "?operation=1"] {
                let resp = app
                    .clone()
                    .oneshot(
                        Request::post(format!("/api/v1/projects/{id}/{action}{query}"))
                            .body(Body::empty())
                            .unwrap(),
                    )
                    .await
                    .unwrap();
                let operation = resp
                    .headers()
                    .get(dux_core::client::stated::OPERATION_HEADER)
                    .map(|value| value.to_str().unwrap().to_string());
                let record = followed_outcome(&app, resp).await;
                assert_eq!(record["kind"], kind, "{action}{query}: {record}");
                assert_eq!(record["id"].as_str(), operation.as_deref());
                assert_ne!(record["state"], "unknown", "{action}{query}: {record}");
            }
        }
    }

    /// The same folder added again with no key is already registered, and
    /// refused in the check's own sentence.
    #[tokio::test]
    async fn a_folder_already_registered_is_refused() {
        let repo = tempfile::tempdir().unwrap();
        init_repo_with_commit(repo.path());
        let path = repo.path().to_string_lossy().to_string();
        let (_tmp, app) = router_no_auth();
        add_project_and_id(&app, &path).await;
        let resp = app.oneshot(post_add(&path)).await.unwrap();
        assert_eq!(resp.status(), axum::http::StatusCode::UNPROCESSABLE_ENTITY);
        assert_eq!(resp.headers()[dux_core::answer::REASON_HEADER], "refused");
        let refused = json_body(resp).await;
        assert!(
            refused["message"]
                .as_str()
                .unwrap()
                .contains("already registered"),
            "{refused}"
        );
    }

    #[tokio::test]
    async fn a_created_project_answers_with_its_location_body_and_idempotency_replay() {
        let repo = tempfile::tempdir().unwrap();
        init_repo_with_commit(repo.path());
        // The real path: the project is stored by it, and macOS reaches the
        // temp folder through a symlink.
        let path = repo
            .path()
            .canonicalize()
            .unwrap()
            .to_string_lossy()
            .to_string();
        let keyed = |path: &str| {
            Request::builder()
                .method("POST")
                .uri("/api/v1/projects")
                .header("content-type", "application/json")
                .header("idempotency-key", "k1")
                .body(Body::from(format!(
                    r#"{{"path":{}}}"#,
                    serde_json::to_string(path).unwrap()
                )))
                .unwrap()
        };

        let (_tmp, app) = router_no_auth();
        let resp = app.clone().oneshot(keyed(&path)).await.unwrap();
        assert_eq!(resp.status(), axum::http::StatusCode::CREATED);
        let location = resp
            .headers()
            .get("location")
            .unwrap()
            .to_str()
            .unwrap()
            .to_string();
        let bytes = axum::body::to_bytes(resp.into_body(), 64 * 1024)
            .await
            .unwrap();
        let json: serde_json::Value = serde_json::from_slice(&bytes).unwrap();
        let id = json["id"].as_str().expect("created id").to_string();
        assert_eq!(location, format!("/api/v1/projects/{id}"));
        assert_eq!(
            json["path"].as_str(),
            Some(path.as_str()),
            "the full project view is returned, not the bare id"
        );

        let resp = app.clone().oneshot(keyed(&path)).await.unwrap();
        assert_eq!(
            resp.status(),
            axum::http::StatusCode::OK,
            "a replayed key returns the recorded project"
        );
        let bytes = axum::body::to_bytes(resp.into_body(), 64 * 1024)
            .await
            .unwrap();
        let json: serde_json::Value = serde_json::from_slice(&bytes).unwrap();
        assert_eq!(json["id"].as_str(), Some(id.as_str()));

        // Followed as an operation, a plain add has already finished when the
        // route answers, and its record names the project it added.
        let other = tempfile::tempdir().unwrap();
        init_repo_with_commit(other.path());
        // The real path, as above.
        let other_path = other
            .path()
            .canonicalize()
            .unwrap()
            .to_string_lossy()
            .to_string();
        let resp = app
            .clone()
            .oneshot(
                Request::builder()
                    .method("POST")
                    .uri("/api/v1/projects?operation=1")
                    .header("content-type", "application/json")
                    .body(Body::from(format!(
                        r#"{{"path":{}}}"#,
                        serde_json::to_string(&other_path).unwrap()
                    )))
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(resp.status(), axum::http::StatusCode::ACCEPTED);
        let record = json_body(resp).await;
        assert_eq!(record["kind"], "project.add");
        assert_eq!(record["state"], "succeeded");
        let added = record["created"][0].as_str().expect("the added project");
        let projects = json_body(
            app.oneshot(
                Request::builder()
                    .uri("/api/v1/projects")
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap(),
        )
        .await;
        let listed = projects
            .as_array()
            .unwrap()
            .iter()
            .find(|p| p["id"] == added)
            .expect("the record names a project the workspace lists");
        assert_eq!(listed["path"].as_str(), Some(other_path.as_str()));
    }

    /// An add answered with its running record and sent again under the same
    /// key after that record would have been pruned answers the project the
    /// first add made, and adds nothing.
    #[tokio::test]
    async fn a_repeated_add_after_its_record_is_pruned_answers_the_project_it_made() {
        let repo = dux_core::test_scratch::ScratchDir::new();
        init_repo_no_commit(repo.path());
        let path = repo.path().to_string_lossy().to_string();
        let tmp = dux_core::test_scratch::ScratchDir::new();
        let paths = crate::test_support::test_paths(tmp.path());
        std::fs::create_dir_all(&paths.worktrees_root).unwrap();
        let mut engine = crate::test_support::bootstrap_test_engine(&paths).unwrap();
        engine.config.server.operation_retention_seconds = 0;
        let handle = crate::test_support::spawn_test_engine(engine, &tmp);
        let app = crate::server::router(handle);
        let keyed = || {
            let mut request = post_add_with_initial_commit(&path);
            request
                .headers_mut()
                .insert("idempotency-key", "pruned-1".parse().unwrap());
            request
        };

        let resp = app.clone().oneshot(keyed()).await.unwrap();
        assert_eq!(resp.status(), axum::http::StatusCode::ACCEPTED);
        let record = json_body(resp).await["id"].as_str().unwrap().to_string();
        let mut ended = false;
        for _ in 0..20 {
            let resp = app
                .clone()
                .oneshot(
                    Request::get(format!("/api/v1/operations/{record}?wait_seconds=1"))
                        .body(Body::empty())
                        .unwrap(),
                )
                .await
                .unwrap();
            if resp.status() == axum::http::StatusCode::NOT_FOUND
                || json_body(resp).await["state"] != "running"
            {
                ended = true;
                break;
            }
        }
        assert!(ended, "the add never ended");
        let listed = || async {
            json_body(
                app.clone()
                    .oneshot(
                        Request::get("/api/v1/projects")
                            .body(Body::empty())
                            .unwrap(),
                    )
                    .await
                    .unwrap(),
            )
            .await
        };
        let projects = listed().await;
        assert_eq!(projects.as_array().map(Vec::len), Some(1), "{projects}");

        let again = app.clone().oneshot(keyed()).await.unwrap();
        let status = again.status();
        let body = json_body(again).await;
        assert_eq!(status, axum::http::StatusCode::OK, "{body}");
        assert_eq!(body["id"], projects[0]["id"], "{body}");
        let projects = listed().await;
        assert_eq!(projects.as_array().map(Vec::len), Some(1), "{projects}");
    }

    /// A save that stops at a field dux is still writing tells whoever reads
    /// its 202 and whoever follows its record while it runs the same sentence:
    /// what is still being written, what was already saved and what was not
    /// attempted, with the names it marks as names.
    #[tokio::test]
    async fn a_save_still_being_written_says_the_same_in_its_answer_and_its_record() {
        use dux_core::operations::{OperationKind, OperationPolicy, Operations};

        let operations = Operations::default();
        operations.open(
            "op-write",
            OperationKind::ConfigWrite,
            OperationPolicy {
                unknown_after: std::time::Duration::from_secs(60),
                retention: std::time::Duration::from_secs(60),
            },
            std::time::Instant::now(),
        );
        let still = dux_core::prose::Prose::new()
            .text("Still writing the startup command for project ")
            .quoted("p1")
            .text(" to config.toml.");
        let response = super::stopped_at(
            &operations,
            crate::engine_actor::ProjectSaveFailure::StillWriting {
                sentence: still.plain(),
                segments: Some(still.segments().to_vec()),
                operation: Some("op-write".to_string()),
            },
            1,
            &["default provider", "startup command", "environment"],
            &[
                dux_core::answer::DonePart::Provider,
                dux_core::answer::DonePart::StartupCommand,
                dux_core::answer::DonePart::Env,
            ],
        );
        assert_eq!(response.status(), axum::http::StatusCode::ACCEPTED);
        let answered = json_body(response).await;
        let followed = serde_json::to_value(
            operations
                .view("op-write", std::time::Instant::now())
                .expect("the record still runs"),
        )
        .unwrap();
        assert_eq!(followed["state"], "running", "{followed}");
        let message = answered["message"].as_str().unwrap_or_default();
        assert!(
            message.starts_with(&still.plain())
                && message.contains(" Already saved before that: the default provider.")
                && message.ends_with(" Not attempted: the environment."),
            "{answered}"
        );
        assert_eq!(followed["message"], answered["message"], "{followed}");
        assert_eq!(followed["segments"], answered["segments"], "{followed}");
        let segments: Vec<dux_core::prose::ProseSegment> =
            serde_json::from_value(answered["segments"].clone()).expect("the segments");
        assert_eq!(
            dux_core::prose::Prose::from_segments(segments.clone()).plain(),
            message
        );
        assert!(
            segments.iter().any(|segment| matches!(
                segment,
                dux_core::prose::ProseSegment::Name { name, .. } if name == "p1"
            )),
            "{answered}"
        );
        operations.finish(
            "op-write",
            dux_core::statusline::StatusTone::Info,
            "Saved the startup command.",
            None,
            std::time::Instant::now(),
        );
        let ended = operations
            .view("op-write", std::time::Instant::now())
            .expect("the record is kept");
        assert_eq!(
            ended.message,
            "Saved the startup command. Already saved before that: the default provider. \
             Not attempted: the environment.",
            "{ended:?}"
        );
    }

    /// A save that stops at a field whose write ends just before the answer
    /// is built still says, in its 202 and its record, what was already saved
    /// and what was not attempted, after the write's own end.
    #[tokio::test]
    async fn a_save_whose_write_ended_first_still_says_what_was_not_attempted() {
        use dux_core::operations::{OperationKind, OperationPolicy, Operations};

        let operations = Operations::default();
        operations.open(
            "op-done",
            OperationKind::ConfigWrite,
            OperationPolicy {
                unknown_after: std::time::Duration::from_secs(60),
                retention: std::time::Duration::from_secs(60),
            },
            std::time::Instant::now(),
        );
        let end = dux_core::prose::Prose::new()
            .text("Saved the startup command for project ")
            .quoted("p1")
            .text(".");
        operations.finish(
            "op-done",
            dux_core::statusline::StatusTone::Info,
            &end.plain(),
            Some(end.segments()),
            std::time::Instant::now(),
        );
        let response = super::stopped_at(
            &operations,
            crate::engine_actor::ProjectSaveFailure::StillWriting {
                sentence: "Still writing the startup command.".to_string(),
                segments: None,
                operation: Some("op-done".to_string()),
            },
            1,
            &["default provider", "startup command", "environment"],
            &[
                dux_core::answer::DonePart::Provider,
                dux_core::answer::DonePart::StartupCommand,
                dux_core::answer::DonePart::Env,
            ],
        );
        assert_eq!(response.status(), axum::http::StatusCode::ACCEPTED);
        let answered = json_body(response).await;
        let expected = format!(
            "{} Already saved before that: the default provider. Not attempted: the environment.",
            end.plain()
        );
        assert_eq!(answered["message"], expected, "{answered}");
        let followed = serde_json::to_value(
            operations
                .view("op-done", std::time::Instant::now())
                .expect("the record is kept"),
        )
        .unwrap();
        assert_eq!(followed["message"], expected, "{followed}");
        assert_eq!(followed["segments"], answered["segments"], "{followed}");
        let segments: Vec<dux_core::prose::ProseSegment> =
            serde_json::from_value(followed["segments"].clone()).expect("the segments");
        assert_eq!(
            dux_core::prose::Prose::from_segments(segments).plain(),
            expected
        );
    }

    /// An add whose check could not read which branch the repository is on,
    /// because the ref its HEAD names is unreadable to git, is dux's failure,
    /// not a refusal, and adds nothing.
    #[tokio::test]
    async fn an_add_whose_check_cannot_read_the_branch_is_dux_failure() {
        let repo = tempfile::tempdir().unwrap();
        init_repo_no_commit(repo.path());
        std::fs::write(repo.path().join(".git/refs/heads/main"), "not a ref\n").unwrap();
        let path = repo.path().to_string_lossy().to_string();
        let (_tmp, app) = router_no_auth();
        let resp = app
            .clone()
            .oneshot(post_add_with_initial_commit(&path))
            .await
            .unwrap();
        let status = resp.status();
        let reason = resp.headers().get(dux_core::answer::REASON_HEADER).cloned();
        let body = json_body(resp).await;
        assert_eq!(
            (status, reason),
            (
                axum::http::StatusCode::INTERNAL_SERVER_ERROR,
                Some(axum::http::HeaderValue::from_static("failed"))
            ),
            "{body}"
        );
        assert!(
            body["message"]
                .as_str()
                .unwrap_or_default()
                .starts_with("dux could not read which branch"),
            "{body}"
        );
        let projects = json_body(
            app.oneshot(
                Request::get("/api/v1/projects")
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap(),
        )
        .await;
        assert_eq!(projects.as_array().map(Vec::len), Some(0), "{projects}");
    }

    /// An add of a repository whose folder dux cannot read is dux's failure,
    /// saying it could not look at the folder and git's reason, never "not a
    /// git repository", and adds nothing.
    #[tokio::test]
    async fn an_add_of_an_unreadable_repository_is_dux_failure() {
        use std::os::unix::fs::PermissionsExt;

        let repo = tempfile::tempdir().unwrap();
        init_repo_with_commit(repo.path());
        let path = repo.path().to_string_lossy().to_string();
        std::fs::set_permissions(repo.path(), std::fs::Permissions::from_mode(0o000)).unwrap();
        let (_tmp, app) = router_no_auth();
        let resp = app.clone().oneshot(post_add(&path)).await;
        std::fs::set_permissions(repo.path(), std::fs::Permissions::from_mode(0o700)).unwrap();
        let resp = resp.unwrap();
        let status = resp.status();
        let reason = resp.headers().get(dux_core::answer::REASON_HEADER).cloned();
        let body = json_body(resp).await;
        assert_eq!(
            (status, reason),
            (
                axum::http::StatusCode::INTERNAL_SERVER_ERROR,
                Some(axum::http::HeaderValue::from_static("failed"))
            ),
            "{body}"
        );
        let message = body["message"].as_str().unwrap_or_default();
        assert!(
            message.starts_with("dux could not look at the folder")
                && message.contains("Permission denied"),
            "{body}"
        );
        let projects = json_body(
            app.oneshot(
                Request::get("/api/v1/projects")
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap(),
        )
        .await;
        assert_eq!(projects.as_array().map(Vec::len), Some(0), "{projects}");
    }

    /// The status, reason and body a plain add of `path` is answered with.
    async fn add_answer(path: &Path) -> (axum::http::StatusCode, String, serde_json::Value) {
        let (_tmp, app) = router_no_auth();
        let resp = app
            .oneshot(post_add(&path.to_string_lossy()))
            .await
            .unwrap();
        let status = resp.status();
        let reason = resp
            .headers()
            .get(dux_core::answer::REASON_HEADER)
            .and_then(|value| value.to_str().ok())
            .unwrap_or_default()
            .to_string();
        (status, reason, json_body(resp).await)
    }

    /// An add of a path that is not there is refused, saying so.
    #[tokio::test]
    async fn an_add_of_a_path_that_does_not_exist_is_refused_saying_so() {
        let root = tempfile::tempdir().unwrap();
        let missing = root.path().join("missing");
        let (status, reason, body) = add_answer(&missing).await;
        assert_eq!(
            (status, reason.as_str()),
            (axum::http::StatusCode::UNPROCESSABLE_ENTITY, "refused"),
            "{body}"
        );
        assert_eq!(
            body["message"],
            format!(
                "{} does not exist. Check the path and try again.",
                missing.display()
            ),
            "{body}"
        );
        assert_eq!(
            body["segments"],
            serde_json::json!([
                { "name": missing.display().to_string(), "quoted": false },
                " does not exist. Check the path and try again."
            ]),
            "{body}"
        );
    }

    /// An add of a file is refused, saying it is not a folder.
    #[tokio::test]
    async fn an_add_of_a_file_is_refused_as_not_a_folder() {
        let root = tempfile::tempdir().unwrap();
        let file = root.path().join("file");
        std::fs::write(&file, "x").unwrap();
        let canonical = std::fs::canonicalize(&file).unwrap();
        let (status, reason, body) = add_answer(&file).await;
        assert_eq!(
            (status, reason.as_str()),
            (axum::http::StatusCode::UNPROCESSABLE_ENTITY, "refused"),
            "{body}"
        );
        assert_eq!(
            body["message"],
            format!(
                "{} is not a folder. Add the folder the repository is in.",
                canonical.display()
            ),
            "{body}"
        );
        assert_eq!(
            body["segments"],
            serde_json::json!([
                { "name": canonical.display().to_string(), "quoted": false },
                " is not a folder. Add the folder the repository is in."
            ]),
            "{body}"
        );
    }

    /// A repository under a folder dux cannot enter is dux's failure, saying
    /// it could not look and why, never that the path is missing or no repository.
    #[tokio::test]
    async fn an_add_under_a_folder_dux_cannot_enter_is_dux_failure() {
        use std::os::unix::fs::PermissionsExt;

        let root = tempfile::tempdir().unwrap();
        let locked = root.path().join("locked");
        let repo = locked.join("repo");
        std::fs::create_dir_all(&repo).unwrap();
        init_repo_with_commit(&repo);
        std::fs::set_permissions(&locked, std::fs::Permissions::from_mode(0o000)).unwrap();
        let answer = add_answer(&repo).await;
        std::fs::set_permissions(&locked, std::fs::Permissions::from_mode(0o700)).unwrap();
        let (status, reason, body) = answer;
        assert_eq!(
            (status, reason.as_str()),
            (axum::http::StatusCode::INTERNAL_SERVER_ERROR, "failed"),
            "{body}"
        );
        let message = body["message"].as_str().unwrap_or_default();
        assert!(
            message.starts_with("dux could not look at the folder")
                && message.contains("Permission denied"),
            "{body}"
        );
    }

    /// A folder whose name holds git's own words for "no repository" and that
    /// git cannot enter, though dux can list it, is a folder git could not
    /// look at: git's verdict is its first line, and the name is only repeated
    /// after it.
    #[tokio::test]
    async fn an_add_of_a_folder_named_like_gits_refusal_is_read_by_what_happened() {
        use std::os::unix::fs::PermissionsExt;

        let root = tempfile::tempdir().unwrap();
        let named = root.path().join("not a git repository");
        let folder = named.join("x");
        std::fs::create_dir_all(&folder).unwrap();
        std::fs::set_permissions(&folder, std::fs::Permissions::from_mode(0o444)).unwrap();
        let answer = add_answer(&folder).await;
        std::fs::set_permissions(&folder, std::fs::Permissions::from_mode(0o700)).unwrap();
        if running_as_root() {
            return;
        }
        let (status, reason, body) = answer;
        assert_eq!(
            (status, reason.as_str()),
            (axum::http::StatusCode::INTERNAL_SERVER_ERROR, "failed"),
            "{body}"
        );
        let message = body["message"].as_str().unwrap_or_default();
        assert!(
            message.starts_with("dux could not look at the folder")
                && message.contains("cannot change to")
                && message.contains("Permission denied"),
            "{body}"
        );
    }

    /// Whether the tests run as root, for which a folder's mode refuses nothing.
    fn running_as_root() -> bool {
        std::process::Command::new("id")
            .arg("-u")
            .output()
            .is_ok_and(|out| out.stdout.starts_with(b"0\n"))
    }

    /// A repository in a folder dux can enter but not list is added: git
    /// reads it, so dux has nothing it could not look at.
    #[tokio::test]
    async fn an_add_of_a_repository_in_a_folder_that_cannot_be_listed_goes_ahead() {
        use std::os::unix::fs::PermissionsExt;

        let repo = tempfile::tempdir().unwrap();
        init_repo_with_commit(repo.path());
        std::fs::set_permissions(repo.path(), std::fs::Permissions::from_mode(0o100)).unwrap();
        let answer = add_answer(repo.path()).await;
        std::fs::set_permissions(repo.path(), std::fs::Permissions::from_mode(0o700)).unwrap();
        if running_as_root() {
            return;
        }
        let (status, _reason, body) = answer;
        assert!(
            matches!(
                status,
                axum::http::StatusCode::CREATED | axum::http::StatusCode::ACCEPTED
            ),
            "{status} {body}"
        );
    }

    /// A folder git stops in for a reason other than finding no repository
    /// (here a `.git` file git cannot read as one) is dux's failure, with git's reason.
    #[tokio::test]
    async fn an_add_where_git_fails_for_another_reason_is_dux_failure_with_gits_reason() {
        let root = tempfile::tempdir().unwrap();
        std::fs::write(root.path().join(".git"), "not a gitfile\n").unwrap();
        let (status, reason, body) = add_answer(root.path()).await;
        assert_eq!(
            (status, reason.as_str()),
            (axum::http::StatusCode::INTERNAL_SERVER_ERROR, "failed"),
            "{body}"
        );
        let message = body["message"].as_str().unwrap_or_default();
        assert!(
            message.starts_with("dux could not look at the folder")
                && message.contains("invalid gitfile format"),
            "{body}"
        );
    }

    /// An add the engine took and whose answer was lost keeps its key: the
    /// same add sent again is told its outcome is not known and is not sent.
    #[tokio::test]
    async fn an_add_whose_answer_was_lost_keeps_its_key_taken() {
        use crate::engine_actor::{EngineRequest, Pass, passing_through};
        use std::sync::atomic::{AtomicUsize, Ordering};

        let repo = dux_core::test_scratch::ScratchDir::new();
        init_repo_with_commit(repo.path());
        let path = repo.path().to_string_lossy().to_string();
        let tmp = dux_core::test_scratch::ScratchDir::new();
        let sent = std::sync::Arc::new(AtomicUsize::new(0));
        let handle = {
            let sent = std::sync::Arc::clone(&sent);
            passing_through(
                crate::test_support::test_engine_handle(&tmp),
                move |request| match request {
                    EngineRequest::ApplyWire(..) => {
                        sent.fetch_add(1, Ordering::SeqCst);
                        Pass::Drop
                    }
                    _ => Pass::Forward,
                },
            )
        };
        let app = crate::server::router(handle);
        let keyed = || {
            let mut request = post_add(&path);
            request
                .headers_mut()
                .insert("idempotency-key", "lost-1".parse().unwrap());
            request
        };

        let first = app.clone().oneshot(keyed()).await.unwrap();
        assert!(!first.status().is_success(), "{}", first.status());
        let again = app.oneshot(keyed()).await.unwrap();
        let status = again.status();
        let reason = again
            .headers()
            .get(dux_core::answer::REASON_HEADER)
            .cloned();
        let body = json_body(again).await;
        assert_eq!(
            (status, reason),
            (
                axum::http::StatusCode::CONFLICT,
                Some(axum::http::HeaderValue::from_static("in-the-way"))
            ),
            "{body}"
        );
        assert!(
            body["message"]
                .as_str()
                .unwrap_or_default()
                .contains("its outcome is not known under this key"),
            "{body}"
        );
        assert_eq!(sent.load(Ordering::SeqCst), 1, "the repeat was not sent");
    }

    /// Two adds sent at once under the same key make one project: the second
    /// is told the first is still being taken, or answers what the first made.
    #[tokio::test]
    async fn two_adds_at_once_under_one_key_make_one_project() {
        let repo = tempfile::tempdir().unwrap();
        init_repo_with_commit(repo.path());
        let path = repo.path().to_string_lossy().to_string();
        let (_tmp, app) = router_no_auth();
        let keyed = || {
            let mut request = post_add(&path);
            request
                .headers_mut()
                .insert("idempotency-key", "at-once-1".parse().unwrap());
            request
        };
        let (first, second) =
            tokio::join!(app.clone().oneshot(keyed()), app.clone().oneshot(keyed()));
        let first_status = first.as_ref().unwrap().status();
        let first = json_body(first.unwrap()).await;
        let second = second.unwrap();
        let second_status = second.status();
        let second_reason = second
            .headers()
            .get(dux_core::answer::REASON_HEADER)
            .cloned();
        let second = json_body(second).await;
        assert_eq!(first_status, axum::http::StatusCode::CREATED, "{first}");
        let still_taken = second_status == axum::http::StatusCode::CONFLICT
            && second_reason == Some(axum::http::HeaderValue::from_static("in-the-way"))
            && second["message"]
                .as_str()
                .unwrap_or_default()
                .contains("earlier request with the same idempotency key is still being taken");
        let replayed = second_status == axum::http::StatusCode::OK
            && first["id"].as_str().is_some_and(|id| !id.is_empty())
            && second["id"] == first["id"];
        assert!(still_taken || replayed, "{second_status} {second}");
        let projects = json_body(
            app.oneshot(
                Request::get("/api/v1/projects")
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap(),
        )
        .await;
        assert_eq!(projects.as_array().map(Vec::len), Some(1), "{projects}");
    }

    /// A keyed, followed plain add ends at dispatch. With finished records
    /// kept for no time and pruned all the while, the same add sent again
    /// answers that record, naming the project it made, and adds nothing.
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn a_repeated_add_that_ended_at_dispatch_answers_its_record_after_a_prune() {
        use std::sync::atomic::{AtomicBool, Ordering};

        let repo = dux_core::test_scratch::ScratchDir::new();
        init_repo_with_commit(repo.path());
        let path = repo.path().to_string_lossy().to_string();
        let tmp = dux_core::test_scratch::ScratchDir::new();
        let paths = crate::test_support::test_paths(tmp.path());
        std::fs::create_dir_all(&paths.worktrees_root).unwrap();
        let mut engine = crate::test_support::bootstrap_test_engine(&paths).unwrap();
        engine.config.server.operation_retention_seconds = 0;
        let handle = crate::test_support::spawn_test_engine(engine, &tmp);
        let operations = handle.operations().clone();
        let pruning = std::sync::Arc::new(AtomicBool::new(true));
        let pruner = {
            let pruning = std::sync::Arc::clone(&pruning);
            std::thread::spawn(move || {
                while pruning.load(Ordering::Relaxed) {
                    operations.view("", std::time::Instant::now());
                }
            })
        };
        let app = crate::server::router(handle);
        let keyed = || {
            Request::builder()
                .method("POST")
                .uri("/api/v1/projects?operation=1")
                .header("content-type", "application/json")
                .header("idempotency-key", "at-dispatch-1")
                .body(Body::from(format!(
                    r#"{{"path":{}}}"#,
                    serde_json::to_string(&path).unwrap()
                )))
                .unwrap()
        };

        let first = app.clone().oneshot(keyed()).await.unwrap();
        let first_status = first.status();
        let first = json_body(first).await;
        let again = app.clone().oneshot(keyed()).await.unwrap();
        pruning.store(false, Ordering::Relaxed);
        pruner.join().unwrap();
        assert_eq!(first_status, axum::http::StatusCode::ACCEPTED, "{first}");
        assert_eq!(first["state"], "succeeded", "{first}");
        let again_status = again.status();
        let again = json_body(again).await;
        assert_eq!(again_status, axum::http::StatusCode::ACCEPTED, "{again}");
        assert_eq!(again["id"], first["id"], "{again}");
        assert_eq!(again["created"], first["created"], "{again}");
        let projects = json_body(
            app.oneshot(
                Request::get("/api/v1/projects")
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap(),
        )
        .await;
        assert_eq!(projects.as_array().map(Vec::len), Some(1), "{projects}");
    }

    /// An add body that asks to clone `url`, with every other flag set too.
    fn clone_body(url: &str) -> super::AddProjectBody {
        super::AddProjectBody {
            clone_url: Some(url.to_string()),
            agent_name: Some("first".to_string()),
            random_name: true,
            ..add_body(&[
                AddFlag::CheckoutDefault,
                AddFlag::CreateInitialCommit,
                AddFlag::InitRepo,
            ])
        }
    }

    #[test]
    fn add_project_command_puts_a_clone_and_a_pull_request_first() {
        use dux_core::wire::WireCommand;
        assert_eq!(
            super::add_project_command(clone_body("https://example.com/r.git")),
            WireCommand::CloneProject {
                url: "https://example.com/r.git".to_string(),
                path: "/repo".to_string(),
                agent_name: Some("first".to_string()),
                random_name: true,
                pull_request: None,
                add_existing: false,
                review_copy: dux_core::clone_project::UpfrontReviewCopy::default(),
            }
        );
        // A pull request, or the add of a checkout for one, outranks a clone
        // address and every other flag; an add with no pull request is still
        // sent to the engine, which refuses it by name.
        let target = dux_core::pr_reference::PullRequestCloneTarget {
            host: "github.com".to_string(),
            owner_repo: "acme/widget".to_string(),
            number: 7,
        };
        for (add_existing, pull_request) in [
            (false, Some(target.clone())),
            (true, Some(target.clone())),
            (true, None),
        ] {
            assert_eq!(
                super::add_project_command(super::AddProjectBody {
                    pull_request: pull_request.clone(),
                    add_existing,
                    ..clone_body("https://example.com/r.git")
                }),
                WireCommand::CloneProject {
                    url: "https://example.com/r.git".to_string(),
                    path: "/repo".to_string(),
                    agent_name: Some("first".to_string()),
                    random_name: true,
                    pull_request,
                    add_existing,
                    review_copy: dux_core::clone_project::UpfrontReviewCopy::default(),
                }
            );
        }
    }

    #[test]
    fn add_project_command_carries_the_review_copy_agreement() {
        use dux_core::wire::WireCommand;
        // The agreement to a review copy a dialog gives before the clone rides
        // the request: the reason it was shown is kept, and a command line's
        // flag carries none.
        let agreed = |fields: serde_json::Value| {
            let mut body = serde_json::json!({
                "path": "/repo",
                "pull_request": { "host": "github.com", "owner_repo": "acme/widget", "number": 7 },
            });
            body.as_object_mut()
                .unwrap()
                .extend(fields.as_object().unwrap().clone());
            match super::add_project_command(serde_json::from_value(body).unwrap()) {
                WireCommand::CloneProject { review_copy, .. } => review_copy,
                other => panic!("{other:?}"),
            }
        };
        assert_eq!(
            agreed(serde_json::json!({
                "review_copy": true,
                "review_copy_reason": "busy",
                "review_copy_branch": "x-review",
            })),
            dux_core::clone_project::UpfrontReviewCopy {
                agreed: true,
                reason: Some("busy".to_string()),
                branch: Some("x-review".to_string()),
                by_flag: false,
            }
        );
        assert_eq!(
            agreed(serde_json::json!({ "review_copy_by_flag": true })),
            dux_core::clone_project::UpfrontReviewCopy {
                agreed: false,
                reason: None,
                branch: None,
                by_flag: true,
            }
        );
    }

    #[test]
    fn add_project_command_follows_the_flag_precedence_ladder() {
        use dux_core::wire::WireCommand;
        assert!(matches!(
            super::add_project_command(clone_body("  ")),
            WireCommand::AddProjectInitRepo { .. }
        ));
        assert!(matches!(
            super::add_project_command(add_body(&[
                AddFlag::CheckoutDefault,
                AddFlag::CreateInitialCommit,
                AddFlag::InitRepo
            ])),
            WireCommand::AddProjectInitRepo { .. }
        ));
        assert!(matches!(
            super::add_project_command(add_body(&[
                AddFlag::CheckoutDefault,
                AddFlag::CreateInitialCommit
            ])),
            WireCommand::AddProjectCreateInitialCommit { .. }
        ));
        assert!(matches!(
            super::add_project_command(add_body(&[AddFlag::CheckoutDefault])),
            WireCommand::AddProjectCheckoutDefault { .. }
        ));
        assert!(matches!(
            super::add_project_command(add_body(&[])),
            WireCommand::AddProject { .. }
        ));
    }

    fn post_add_flags(path: &str, flags: &str) -> Request<Body> {
        let body = format!(
            r#"{{"path":{}{}}}"#,
            serde_json::to_string(path).unwrap(),
            flags
        );
        Request::builder()
            .method("POST")
            .uri("/api/v1/projects")
            .header("content-type", "application/json")
            .body(Body::from(body))
            .unwrap()
    }

    /// The add's checks run in the route, and a refusal is answered at once as
    /// refused, in the check's own sentence, for each add flow and whether or
    /// not the client follows the change. The folder is a name chip, so the
    /// browser draws it as one and the sentence's plain spelling leaves it bare.
    #[tokio::test]
    async fn an_add_of_a_folder_that_is_no_repository_is_refused_at_once() {
        let folder = tempfile::tempdir().unwrap();
        let path = folder.path().to_string_lossy().into_owned();
        let canonical = std::fs::canonicalize(folder.path()).unwrap();
        let named = canonical.display().to_string();
        let expected = format!("{named} is not a git repository.");
        for (uri, flags) in [
            ("/api/v1/projects", ""),
            ("/api/v1/projects?operation=1", ""),
            ("/api/v1/projects", r#","checkout_default":true"#),
            ("/api/v1/projects", r#","create_initial_commit":true"#),
        ] {
            let (_tmp, app) = router_no_auth();
            let mut request = post_add_flags(&path, flags);
            *request.uri_mut() = uri.parse().unwrap();
            let resp = app.oneshot(request).await.unwrap();
            assert_eq!(
                resp.status(),
                axum::http::StatusCode::UNPROCESSABLE_ENTITY,
                "{uri}{flags}"
            );
            assert_eq!(resp.headers()[dux_core::answer::REASON_HEADER], "refused");
            let body = json_body(resp).await;
            assert_eq!(body["error"], "refused", "{uri}{flags}");
            assert_eq!(body["message"], expected.as_str(), "{uri}{flags}");
            assert_eq!(
                body["segments"],
                serde_json::json!([
                    { "name": named, "quoted": false },
                    " is not a git repository."
                ]),
                "{uri}{flags}"
            );
        }
    }

    #[tokio::test]
    async fn a_malformed_add_body_is_a_400_not_a_422() {
        // 422 on this route means an add that was dispatched and failed, and the
        // browser suppresses that toast. A body it could not read must not
        // borrow the same code.
        let (_tmp, app) = router_no_auth();
        for sent in [r#"{"path":42}"#, "{not json"] {
            let request = Request::builder()
                .method("POST")
                .uri("/api/v1/projects")
                .header("content-type", "application/json")
                .body(Body::from(sent))
                .unwrap();
            let resp = app.clone().oneshot(request).await.unwrap();
            let status = resp.status();
            let reason = resp.headers().get(dux_core::answer::REASON_HEADER).cloned();
            let bytes = axum::body::to_bytes(resp.into_body(), 64 * 1024)
                .await
                .unwrap();
            let body: serde_json::Value = serde_json::from_slice(&bytes)
                .unwrap_or_else(|_| String::from_utf8_lossy(&bytes).into());
            assert_eq!(
                (status, reason),
                (
                    axum::http::StatusCode::BAD_REQUEST,
                    Some(axum::http::HeaderValue::from_static("invalid"))
                ),
                "{sent}: {body}"
            );
            assert_eq!(body["error"], "invalid", "{sent}: {body}");
        }
    }

    /// A body a project PATCH cannot read answers `400 invalid` in the envelope,
    /// never a 422 that means a change dux dispatched and did not make.
    #[tokio::test]
    async fn a_malformed_project_patch_body_is_a_400_not_a_422() {
        let (_tmp, app) = router_no_auth();
        for sent in [r#"{"provider":42}"#, "{not json"] {
            let request = Request::builder()
                .method("PATCH")
                .uri("/api/v1/projects/p1")
                .header("content-type", "application/json")
                .body(Body::from(sent))
                .unwrap();
            let resp = app.clone().oneshot(request).await.unwrap();
            let status = resp.status();
            let reason = resp.headers().get(dux_core::answer::REASON_HEADER).cloned();
            let bytes = axum::body::to_bytes(resp.into_body(), 64 * 1024)
                .await
                .unwrap();
            let body: serde_json::Value = serde_json::from_slice(&bytes)
                .unwrap_or_else(|_| String::from_utf8_lossy(&bytes).into());
            assert_eq!(
                (status, reason),
                (
                    axum::http::StatusCode::BAD_REQUEST,
                    Some(axum::http::HeaderValue::from_static("invalid"))
                ),
                "{sent}: {body}"
            );
            assert_eq!(body["error"], "invalid", "{sent}: {body}");
        }
    }

    /// A query the create, add and project routes cannot read is answered
    /// invalid by the scheme, before anything else is looked at.
    #[tokio::test]
    async fn a_malformed_operation_query_is_invalid_on_every_route() {
        let (_tmp, app) = router_no_auth();
        let routes = [
            ("POST", "/api/v1/projects", r#"{"path":"/nowhere"}"#),
            (
                "POST",
                "/api/v1/sessions",
                r#"{"kind":"new","project_id":"p1"}"#,
            ),
            ("DELETE", "/api/v1/projects/p1", ""),
            ("DELETE", "/api/v1/projects/p1?delete_worktrees=perhaps", ""),
            ("DELETE", "/api/v1/sessions/s1", ""),
            ("POST", "/api/v1/projects/reorder", r#"{"project_ids":[]}"#),
            ("POST", "/api/v1/projects/p1/pull", ""),
            (
                "POST",
                "/api/v1/projects/p1/base-branch",
                r#"{"branch":"main"}"#,
            ),
        ];
        for (method, uri, body) in routes {
            let separator = if uri.contains('?') { '&' } else { '?' };
            let uri = format!("{uri}{separator}operation=maybe");
            let mut request = Request::builder().method(method).uri(&uri);
            if !body.is_empty() {
                request = request.header("content-type", "application/json");
            }
            let resp = app
                .clone()
                .oneshot(request.body(Body::from(body)).unwrap())
                .await
                .unwrap();
            let status = resp.status();
            let reason = resp.headers().get(dux_core::answer::REASON_HEADER).cloned();
            let bytes = axum::body::to_bytes(resp.into_body(), 64 * 1024)
                .await
                .unwrap();
            assert_eq!(
                (status, reason),
                (
                    axum::http::StatusCode::BAD_REQUEST,
                    Some(axum::http::HeaderValue::from_static("invalid"))
                ),
                "{method} {uri}: {}",
                String::from_utf8_lossy(&bytes)
            );
        }
    }

    #[tokio::test]
    async fn clone_url_then_init_repo_outrank_the_other_add_flags() {
        // The precedence ladder: a plain folder sent with every flag set must be
        // initialized as a repository, which only `init_repo` can do.
        let folder = dux_core::test_scratch::ScratchDir::new();
        let path = folder.path().to_string_lossy().to_string();

        let (_tmp, app) = router_no_auth();
        let resp = app
            .clone()
            .oneshot(post_add_flags(
                &path,
                r#","init_repo":true,"create_initial_commit":true,"checkout_default":true"#,
            ))
            .await
            .unwrap();
        let record = followed_outcome(&app, resp).await;
        assert_eq!(record["state"], "succeeded", "{record}");
        assert!(
            folder.path().join(".git").exists(),
            "init_repo must win and initialize the folder"
        );

        // A clone address outranks it in turn: the route answers at once with
        // the clone's record, and a check that refuses answers 422 with its
        // sentence.
        let (_tmp, app) = router_no_auth();
        let dest = std::fs::canonicalize(folder.path()).unwrap().join("clone");
        let flags = r#","clone_url":"/nowhere/remote.git","agent_name":"first","init_repo":true,"create_initial_commit":true,"checkout_default":true"#;
        let resp = app
            .clone()
            .oneshot(post_add_flags(&dest.to_string_lossy(), flags))
            .await
            .unwrap();
        assert_eq!(resp.status(), axum::http::StatusCode::ACCEPTED);
        let record = json_body(resp).await;
        assert_eq!(record["kind"], "project.add");
        let resp = app
            .oneshot(post_add_flags("relative/clone", flags))
            .await
            .unwrap();
        assert_eq!(resp.status(), axum::http::StatusCode::UNPROCESSABLE_ENTITY);
        let sentence = axum::body::to_bytes(resp.into_body(), 64 * 1024)
            .await
            .unwrap();
        assert!(
            String::from_utf8_lossy(&sentence).contains("isn't an absolute path"),
            "{sentence:?}"
        );

        // A pull request outranks the clone address and every other flag: the
        // server takes the pull request path, which here refuses because
        // GitHub integration is off, where a plain clone would have answered
        // 202 for either body.
        for flags in [
            r#","clone_url":"/nowhere/remote.git","init_repo":true,"pull_request":{"host":"github.com","owner_repo":"acme/widget","number":7}"#,
            r#","pull_request":{"host":"github.com","owner_repo":"acme/widget","number":7}"#,
        ] {
            let (_tmp, app) = router_no_auth();
            let resp = app
                .oneshot(post_add_flags(&dest.to_string_lossy(), flags))
                .await
                .unwrap();
            assert_eq!(
                resp.status(),
                axum::http::StatusCode::UNPROCESSABLE_ENTITY,
                "{flags}"
            );
            let sentence = axum::body::to_bytes(resp.into_body(), 64 * 1024)
                .await
                .unwrap();
            assert!(
                String::from_utf8_lossy(&sentence).contains("requires GitHub integration"),
                "{flags}: {sentence:?}"
            );
        }
    }

    /// Body of the identity-free add, run by the parent test below in a child
    /// process because only the process environment reaches the git commands
    /// the worker spawns.
    #[tokio::test]
    #[ignore = "helper process for add_with_init_repo_succeeds_with_no_git_identity"]
    async fn add_init_repo_identity_free_child() {
        let Ok(folder) = std::env::var("DUX_TEST_INIT_REPO_FOLDER") else {
            return;
        };
        let (_tmp, app) = router_no_auth();
        let resp = app
            .clone()
            .oneshot(post_add_flags(&folder, r#","init_repo":true"#))
            .await
            .unwrap();
        let record = followed_outcome(&app, resp).await;
        assert_eq!(record["state"], "succeeded", "{record}");
        assert!(dux_core::git::repo_has_commits(Path::new(&folder)));
    }

    #[tokio::test]
    async fn add_with_init_repo_succeeds_with_no_git_identity() {
        // The exact condition a clean CI runner boots in: no configured
        // identity and no synthesizable one. Adopting a plain folder must still
        // succeed, because the commit it needs is dux's own.
        let folder = tempfile::tempdir().unwrap();
        let home = tempfile::tempdir().unwrap();

        // The env is hand-rolled rather than reusing dux-core's
        // `test_support::isolate_git_config`, which is `pub(crate)` to that
        // crate. `user.useConfigOnly` rides in through `GIT_CONFIG_COUNT`,
        // git's own env transport for `-c`, because the folder git is about to
        // initialize has no config file to write it into yet; without it a
        // dotted hostname would let git synthesize an address and the fallback
        // would rightly never fire.
        let out = std::process::Command::new(std::env::current_exe().unwrap())
            .args([
                "--exact",
                "project_actions::tests::add_init_repo_identity_free_child",
                "--ignored",
                "--nocapture",
            ])
            .env("DUX_TEST_INIT_REPO_FOLDER", folder.path())
            // This process outlives the child and removes the folder only after it ends.
            .env(dux_core::test_scratch::SPAWNED_BY_A_TEST, "1")
            .env("HOME", home.path())
            .env("XDG_CONFIG_HOME", home.path().join("config"))
            .env("GIT_CONFIG_NOSYSTEM", "1")
            .env("GIT_CONFIG_SYSTEM", "/dev/null")
            .env("GIT_CONFIG_GLOBAL", "/dev/null")
            .env("GIT_CONFIG_COUNT", "1")
            .env("GIT_CONFIG_KEY_0", "user.useConfigOnly")
            .env("GIT_CONFIG_VALUE_0", "true")
            .env_remove("GIT_CONFIG_PARAMETERS")
            .env_remove("GIT_AUTHOR_NAME")
            .env_remove("GIT_AUTHOR_EMAIL")
            .env_remove("GIT_COMMITTER_NAME")
            .env_remove("GIT_COMMITTER_EMAIL")
            .env_remove("EMAIL")
            .env_remove("EMAIL_ADDRESS")
            .output()
            .expect("re-run the test binary");
        assert!(
            out.status.success(),
            "the identity-free add must succeed:\n{}\n{}",
            String::from_utf8_lossy(&out.stdout),
            String::from_utf8_lossy(&out.stderr)
        );
    }

    #[tokio::test]
    async fn create_initial_commit_outranks_checkout_default() {
        // An unborn repo has no default branch to check out, so the birth flag
        // must win over `checkout_default` when both arrive.
        let repo = dux_core::test_scratch::ScratchDir::new();
        init_repo_no_commit(repo.path());
        let path = repo.path().to_string_lossy().to_string();

        let (_tmp, app) = router_no_auth();
        let resp = app
            .clone()
            .oneshot(post_add_flags(
                &path,
                r#","create_initial_commit":true,"checkout_default":true"#,
            ))
            .await
            .unwrap();
        let record = followed_outcome(&app, resp).await;
        assert_eq!(record["state"], "succeeded", "{record}");
        assert!(dux_core::git::repo_has_commits(repo.path()));
    }

    #[tokio::test]
    async fn add_with_init_repo_flag_rejects_subdirs_and_existing_repos() {
        // Catches validation bypass at the HTTP boundary: `init_repo: true`
        // must be refused for a repo subdirectory and for an existing repo
        // root, with the engine's validation messages surfacing as 400s.
        let repo = tempfile::tempdir().unwrap();
        init_repo_no_commit(repo.path());
        let sub = repo.path().join("src");
        std::fs::create_dir(&sub).unwrap();

        let (_tmp, app) = router_no_auth();
        let resp = app
            .oneshot(post_add_init_repo(&sub.to_string_lossy()))
            .await
            .unwrap();
        assert_eq!(resp.status(), axum::http::StatusCode::UNPROCESSABLE_ENTITY);
        assert!(
            !sub.join(".git").exists(),
            "no nested repository may have been created"
        );

        let (_tmp, app) = router_no_auth();
        let resp = app
            .oneshot(post_add_init_repo(&repo.path().to_string_lossy()))
            .await
            .unwrap();
        assert_eq!(
            resp.status(),
            axum::http::StatusCode::UNPROCESSABLE_ENTITY,
            "an existing repo root must not be re-initialized"
        );
    }

    /// Init a repo with `git init` and one commit.
    fn init_repo_with_commit(dir: &Path) {
        init_repo_no_commit(dir);
        let run = |args: &[&str]| {
            let ok = dux_core::test_git::fixture_git()
                .args(args)
                .current_dir(dir)
                .output()
                .unwrap()
                .status
                .success();
            assert!(ok, "git {args:?} failed");
        };
        run(&["commit", "--allow-empty", "-q", "-m", "init"]);
    }

    fn commit_count(dir: &Path) -> String {
        let out = dux_core::test_git::fixture_git()
            .args(["rev-list", "--count", "HEAD"])
            .current_dir(dir)
            .output()
            .unwrap();
        String::from_utf8_lossy(&out.stdout).trim().to_string()
    }

    #[tokio::test]
    async fn create_initial_commit_flag_on_already_born_repo_registers_without_a_second_commit() {
        // Race: a commit landed between the client's inspect and this request.
        // The flag must gracefully register the repo (no error, no extra commit),
        // not hard-fail: it's a bootstrap no-op when there's nothing to bootstrap.
        let repo = tempfile::tempdir().unwrap();
        init_repo_with_commit(repo.path());
        let before = commit_count(repo.path());
        let path = repo.path().to_string_lossy().to_string();

        let (_tmp, app) = router_no_auth();
        let resp = app
            .oneshot(post_add_with_initial_commit(&path))
            .await
            .unwrap();
        assert_eq!(resp.status(), axum::http::StatusCode::CREATED);
        assert_eq!(
            commit_count(repo.path()),
            before,
            "a born repo must not gain a second commit"
        );
    }

    /// A provider no configured provider matches is refused, naming the field
    /// that stopped the save, before anything else is applied.
    #[tokio::test]
    async fn a_project_provider_that_is_not_configured_is_refused_naming_the_field() {
        let (_tmp, app) = router_with_project_engine(|_| {});
        let resp = app
            .clone()
            .oneshot(
                Request::builder()
                    .method("PATCH")
                    .uri("/api/v1/projects/p1")
                    .header("content-type", "application/json")
                    .body(Body::from(
                        serde_json::json!({ "provider": "nope", "auto_reopen_agents": true })
                            .to_string(),
                    ))
                    .unwrap(),
            )
            .await
            .unwrap();
        let status = resp.status();
        let reason = resp.headers().get(dux_core::answer::REASON_HEADER).cloned();
        let field = resp
            .headers()
            .get(dux_core::client::stated::FIELD_HEADER)
            .cloned();
        let body = json_body(resp).await;
        assert_eq!(
            status,
            axum::http::StatusCode::UNPROCESSABLE_ENTITY,
            "{body}"
        );
        assert_eq!(
            reason,
            Some(axum::http::HeaderValue::from_static("refused")),
            "{body}"
        );
        assert_eq!(
            field,
            Some(axum::http::HeaderValue::from_static("provider")),
            "{body}"
        );
        assert_eq!(body["error"], "refused", "{body}");
        assert!(
            body["message"]
                .as_str()
                .is_some_and(|message| message.contains("is not configured")),
            "{body}"
        );
    }

    /// PATCH a project's settings and assert the route took it.
    async fn patch_settings(app: &axum::Router, id: &str, body: serde_json::Value) {
        let resp = app
            .clone()
            .oneshot(
                Request::builder()
                    .method("PATCH")
                    .uri(format!("/api/v1/projects/{id}"))
                    .header("content-type", "application/json")
                    .body(Body::from(body.to_string()))
                    .unwrap(),
            )
            .await
            .unwrap();
        let status = resp.status();
        let bytes = axum::body::to_bytes(resp.into_body(), 64 * 1024)
            .await
            .unwrap();
        assert_eq!(
            status,
            axum::http::StatusCode::OK,
            "PATCH {body} answered: {}",
            String::from_utf8_lossy(&bytes)
        );
    }

    /// Wait until the project's three scalar settings read `expected`, as the
    /// projects listing reports them (`[provider, auto_reopen_agents,
    /// startup_command]`); the save lands on a worker, after the PATCH answers.
    async fn wait_for_settings(app: &axum::Router, id: &str, expected: serde_json::Value) {
        let mut seen = serde_json::Value::Null;
        for _ in 0..100 {
            let resp = app
                .clone()
                .oneshot(
                    Request::builder()
                        .uri("/api/v1/projects")
                        .body(Body::empty())
                        .unwrap(),
                )
                .await
                .unwrap();
            let projects = json_body(resp).await;
            let project = projects
                .as_array()
                .unwrap()
                .iter()
                .find(|p| p["id"] == id)
                .expect("the project is listed")
                .clone();
            seen = serde_json::json!([
                project["explicit_default_provider"],
                project["auto_reopen_agents"],
                project["startup_command"],
            ]);
            if seen == expected {
                return;
            }
            tokio::time::sleep(std::time::Duration::from_millis(50)).await;
        }
        panic!("the settings never read {expected}; last seen {seen}");
    }

    /// Each scalar setting is tri-state on the wire: an absent field is left
    /// alone, `null` clears it (what the web's Inherit and empty fields send),
    /// and a value sets it.
    #[tokio::test]
    async fn a_project_patch_sets_clears_and_leaves_each_setting_alone() {
        let repo = tempfile::tempdir().unwrap();
        init_repo_with_commit(repo.path());
        let (_tmp, app) = router_no_auth();
        let id = add_project_and_id(&app, &repo.path().to_string_lossy()).await;
        wait_for_settings(&app, &id, serde_json::json!([null, null, null])).await;

        patch_settings(
            &app,
            &id,
            serde_json::json!({
                "provider": "codex",
                "auto_reopen_agents": false,
                "startup_command": "make setup",
            }),
        )
        .await;
        wait_for_settings(&app, &id, serde_json::json!(["codex", false, "make setup"])).await;

        patch_settings(&app, &id, serde_json::json!({ "startup_command": null })).await;
        wait_for_settings(&app, &id, serde_json::json!(["codex", false, null])).await;

        patch_settings(&app, &id, serde_json::json!({ "provider": null })).await;
        wait_for_settings(&app, &id, serde_json::json!([null, false, null])).await;

        patch_settings(&app, &id, serde_json::json!({ "auto_reopen_agents": null })).await;
        wait_for_settings(&app, &id, serde_json::json!([null, null, null])).await;
    }

    /// Send one project variable change: `Some(value)` sets `name`, `None` removes it.
    async fn change_variable(
        app: &axum::Router,
        id: &str,
        name: &str,
        value: Option<&str>,
    ) -> axum::response::Response {
        let request = Request::builder().uri(format!("/api/v1/projects/{id}/env/{name}"));
        let request = match value {
            Some(value) => request
                .method("PUT")
                .header("content-type", "application/json")
                .body(Body::from(
                    serde_json::json!({ "value": value }).to_string(),
                )),
            None => request.method("DELETE").body(Body::empty()),
        };
        app.clone().oneshot(request.unwrap()).await.unwrap()
    }

    /// The project's variables as the projects listing reports them.
    async fn listed_env(app: &axum::Router, id: &str) -> serde_json::Value {
        let resp = app
            .clone()
            .oneshot(
                Request::builder()
                    .uri("/api/v1/projects")
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        let projects = json_body(resp).await;
        let project = projects
            .as_array()
            .unwrap()
            .iter()
            .find(|p| p["id"] == id)
            .expect("the project is listed");
        project["env"].clone()
    }

    #[tokio::test]
    async fn one_project_variable_is_set_and_removed_leaving_the_others_alone() {
        let repo = tempfile::tempdir().unwrap();
        init_repo_with_commit(repo.path());
        let (tmp, app) = router_no_auth();
        let id = add_project_and_id(&app, &repo.path().to_string_lossy()).await;
        patch_settings(
            &app,
            &id,
            serde_json::json!({ "env": { "A": "1", "B": "2" } }),
        )
        .await;

        let set = change_variable(&app, &id, "C", Some("$HOME/3")).await;
        assert_eq!(set.status(), axum::http::StatusCode::OK);
        let removed = change_variable(&app, &id, "A", None).await;
        assert_eq!(removed.status(), axum::http::StatusCode::OK);
        let already_gone = change_variable(&app, &id, "A", None).await;
        assert_eq!(already_gone.status(), axum::http::StatusCode::OK);

        assert_eq!(
            listed_env(&app, &id).await,
            serde_json::json!({ "B": "2", "C": "$HOME/3" })
        );
        let config = std::fs::read_to_string(tmp.path().join("config.toml")).unwrap();
        assert!(config.contains("C = \"$HOME/3\""), "{config}");
        assert!(!config.contains("A = \"1\""), "{config}");
    }

    /// A settings save carries only the variables its dialog changed, so a
    /// variable set from the command line while the dialog was open survives it.
    #[tokio::test]
    async fn a_settings_save_changes_only_the_variables_it_names() {
        let repo = tempfile::tempdir().unwrap();
        init_repo_with_commit(repo.path());
        let (tmp, app) = router_no_auth();
        let id = add_project_and_id(&app, &repo.path().to_string_lossy()).await;
        patch_settings(
            &app,
            &id,
            serde_json::json!({ "env": { "A": "1", "B": "2" } }),
        )
        .await;

        let set = change_variable(&app, &id, "X", Some("from-the-shell")).await;
        assert_eq!(set.status(), axum::http::StatusCode::OK);
        patch_settings(
            &app,
            &id,
            serde_json::json!({ "env": { "B": "3", "A": null } }),
        )
        .await;

        assert_eq!(
            listed_env(&app, &id).await,
            serde_json::json!({ "B": "3", "X": "from-the-shell" })
        );
        let config = std::fs::read_to_string(tmp.path().join("config.toml")).unwrap();
        assert!(config.contains("X = \"from-the-shell\""), "{config}");
    }

    /// Changes sent at the same moment are each either saved and kept, or
    /// refused because an earlier change to the project is still being saved
    /// and left out; at least one lands, and none answered as saved is lost.
    #[tokio::test]
    async fn variables_changed_at_the_same_moment_land_or_are_refused() {
        let repo = tempfile::tempdir().unwrap();
        init_repo_with_commit(repo.path());
        let (tmp, app) = router_no_auth();
        let id = add_project_and_id(&app, &repo.path().to_string_lossy()).await;
        patch_settings(&app, &id, serde_json::json!({ "env": { "GONE": "x" } })).await;

        let names: Vec<String> = (0..8).map(|n| format!("VAR_{n}")).collect();
        let mut changes: Vec<_> = names
            .iter()
            .map(|name| change_variable(&app, &id, name, Some(name)))
            .collect();
        changes.push(change_variable(&app, &id, "GONE", None));
        let mut expected =
            serde_json::Map::from_iter([("GONE".to_string(), serde_json::json!("x"))]);
        let mut landed = 0;
        let sent = names.iter().map(Some).chain([None]);
        for (name, answer) in sent.zip(futures_util::future::join_all(changes).await) {
            match answer.status() {
                axum::http::StatusCode::OK => {
                    landed += 1;
                    match name {
                        Some(name) => {
                            expected.insert(name.clone(), serde_json::json!(name));
                        }
                        None => {
                            expected.remove("GONE");
                        }
                    }
                }
                axum::http::StatusCode::CONFLICT => {
                    assert_eq!(
                        answer
                            .headers()
                            .get(dux_core::answer::REASON_HEADER)
                            .and_then(|header| header.to_str().ok()),
                        Some("in-the-way")
                    );
                    let bytes = axum::body::to_bytes(answer.into_body(), 64 * 1024)
                        .await
                        .unwrap();
                    let body = String::from_utf8_lossy(&bytes);
                    assert!(
                        body.contains("an earlier change to this project is still being saved"),
                        "{body}"
                    );
                }
                other => panic!("{name:?} answered {other}"),
            }
        }
        assert!(landed > 0, "at least one change lands");

        assert_eq!(
            listed_env(&app, &id).await,
            serde_json::Value::Object(expected.clone())
        );
        let config = std::fs::read_to_string(tmp.path().join("config.toml")).unwrap();
        for name in &names {
            assert_eq!(
                config.contains(&format!("{name} = \"{name}\"")),
                expected.contains_key(name),
                "{config}"
            );
        }
        assert_eq!(
            config.contains("GONE"),
            expected.contains_key("GONE"),
            "{config}"
        );
        let stored =
            dux_core::storage::SessionStore::open_live(&tmp.path().join("sessions.sqlite3"))
                .unwrap()
                .load_projects()
                .unwrap();
        let stored = stored.iter().find(|p| p.id == id).expect("stored");
        assert_eq!(
            stored.env.keys().collect::<Vec<_>>(),
            expected.keys().collect::<Vec<_>>()
        );
    }

    /// A name or value an agent's launch would refuse is refused before it is
    /// saved, and the refusal never repeats the value.
    #[tokio::test]
    async fn a_variable_no_agent_could_start_with_is_refused_without_its_value() {
        let repo = tempfile::tempdir().unwrap();
        init_repo_with_commit(repo.path());
        let (_tmp, app) = router_no_auth();
        let id = add_project_and_id(&app, &repo.path().to_string_lossy()).await;
        patch_settings(&app, &id, serde_json::json!({ "env": { "KEEP": "1" } })).await;

        for (name, value) in [
            ("1BAD", "fine"),
            ("GOOD", "secret-${unclosed"),
            ("GOOD", "secret-first-line\nsecond-line"),
        ] {
            let refused = change_variable(&app, &id, name, Some(value)).await;
            assert_eq!(refused.status(), axum::http::StatusCode::BAD_REQUEST);
            let header = |name: &str| {
                refused
                    .headers()
                    .get(name)
                    .and_then(|header| header.to_str().ok())
                    .map(str::to_string)
            };
            assert_eq!(
                (
                    header(dux_core::answer::REASON_HEADER),
                    header(dux_core::client::stated::FIELD_HEADER)
                ),
                (Some("invalid".to_string()), Some("env".to_string()))
            );
            let bytes = axum::body::to_bytes(refused.into_body(), 64 * 1024)
                .await
                .unwrap();
            let body = String::from_utf8_lossy(&bytes);
            assert!(!body.contains("secret"), "{body}");
            assert!(body.contains("not"), "{body}");
        }
        let settings = app
            .clone()
            .oneshot(
                Request::builder()
                    .method("PATCH")
                    .uri(format!("/api/v1/projects/{id}"))
                    .header("content-type", "application/json")
                    .body(Body::from(
                        serde_json::json!({ "env": { "GOOD": "secret-a\nsecret-b" } }).to_string(),
                    ))
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(settings.status(), axum::http::StatusCode::BAD_REQUEST);
        assert_eq!(
            settings
                .headers()
                .get(dux_core::answer::REASON_HEADER)
                .and_then(|header| header.to_str().ok()),
            Some("invalid")
        );
        let bytes = axum::body::to_bytes(settings.into_body(), 64 * 1024)
            .await
            .unwrap();
        assert!(
            !String::from_utf8_lossy(&bytes).contains("secret"),
            "{}",
            String::from_utf8_lossy(&bytes)
        );
        assert_eq!(
            listed_env(&app, &id).await,
            serde_json::json!({ "KEEP": "1" })
        );

        let unknown = change_variable(&app, "nope", "GOOD", Some("x")).await;
        assert_eq!(unknown.status(), axum::http::StatusCode::NOT_FOUND);
    }

    /// A router whose project `p1` was loaded from config.toml with two
    /// variables no agent could start with, `1BAD` and `2BAD`, beside `KEEP`.
    fn router_with_unstartable_variables() -> (dux_core::test_scratch::ScratchDir, axum::Router) {
        let tmp = dux_core::test_scratch::ScratchDir::new();
        let repo = tmp.path().join("repo");
        std::fs::create_dir_all(&repo).unwrap();
        init_repo_with_commit(&repo);
        let paths = crate::test_support::test_paths(tmp.path());
        std::fs::create_dir_all(&paths.worktrees_root).unwrap();
        std::fs::write(
            &paths.config_path,
            format!(
                "[[projects]]\nid = \"p1\"\npath = \"{}\"\nname = \"Project\"\n\n\
                 [projects.env]\n\"1BAD\" = \"x\"\n\"2BAD\" = \"y\"\nKEEP = \"1\"\n",
                repo.to_string_lossy()
            ),
        )
        .unwrap();
        let engine = crate::test_support::bootstrap_test_engine(&paths).unwrap();
        let handle = crate::test_support::spawn_test_engine(engine, &tmp);
        (tmp, crate::server::router(handle))
    }

    /// Only setting a variable checks it: one saved with a name no agent
    /// accepts can still be removed, from the settings save and on its own.
    #[tokio::test]
    async fn a_variable_saved_with_an_invalid_name_can_be_removed() {
        let (_tmp, app) = router_with_unstartable_variables();
        assert_eq!(
            listed_env(&app, "p1").await,
            serde_json::json!({ "1BAD": "x", "2BAD": "y", "KEEP": "1" })
        );

        patch_settings(&app, "p1", serde_json::json!({ "env": { "1BAD": null } })).await;
        let removed = change_variable(&app, "p1", "2BAD", None).await;
        assert_eq!(removed.status(), axum::http::StatusCode::OK);

        assert_eq!(
            listed_env(&app, "p1").await,
            serde_json::json!({ "KEEP": "1" })
        );
    }

    /// A settings save whose variables would be refused saves none of its
    /// other fields either.
    #[tokio::test]
    async fn a_settings_save_with_a_refused_variable_saves_nothing() {
        let repo = tempfile::tempdir().unwrap();
        init_repo_with_commit(repo.path());
        let (_tmp, app) = router_no_auth();
        let id = add_project_and_id(&app, &repo.path().to_string_lossy()).await;
        wait_for_settings(&app, &id, serde_json::json!([null, null, null])).await;

        let refused = app
            .clone()
            .oneshot(
                Request::builder()
                    .method("PATCH")
                    .uri(format!("/api/v1/projects/{id}"))
                    .header("content-type", "application/json")
                    .body(Body::from(
                        serde_json::json!({
                            "auto_reopen_agents": false,
                            "startup_command": "make setup",
                            "env": { "GOOD": "a\nb" },
                        })
                        .to_string(),
                    ))
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(refused.status(), axum::http::StatusCode::BAD_REQUEST);
        let header = |name: &str| {
            refused
                .headers()
                .get(name)
                .and_then(|header| header.to_str().ok())
                .map(str::to_string)
        };
        assert_eq!(
            (
                header(dux_core::answer::REASON_HEADER),
                header(dux_core::client::stated::FIELD_HEADER),
            ),
            (Some("invalid".to_string()), Some("env".to_string()))
        );
        let bytes = axum::body::to_bytes(refused.into_body(), 64 * 1024)
            .await
            .unwrap();
        let body = String::from_utf8_lossy(&bytes);
        assert!(!body.contains("Already saved"), "{body}");
        assert!(
            body.contains("GOOD"),
            "the refusal names the variable: {body}"
        );

        // A later save lands, so the refused one had its chance to be written.
        patch_settings(&app, &id, serde_json::json!({ "env": { "LATER": "1" } })).await;
        assert_eq!(
            listed_env(&app, &id).await,
            serde_json::json!({ "LATER": "1" })
        );
        wait_for_settings(&app, &id, serde_json::json!([null, null, null])).await;
    }

    /// Add a committed repo as a project through the same router and return its id.
    async fn add_project_and_id(app: &axum::Router, path: &str) -> String {
        let resp = app.clone().oneshot(post_add(path)).await.unwrap();
        assert_eq!(resp.status(), axum::http::StatusCode::CREATED);
        let bytes = axum::body::to_bytes(resp.into_body(), 64 * 1024)
            .await
            .unwrap();
        let json: serde_json::Value = serde_json::from_slice(&bytes).unwrap();
        json["id"].as_str().expect("created id").to_string()
    }

    /// Remove project `id`, keeping its worktrees.
    fn delete_project_req(id: &str) -> Request<Body> {
        delete_project_at(format!("/api/v1/projects/{id}"))
    }

    /// Remove project `id` and its worktrees.
    fn delete_project_and_worktrees_req(id: &str) -> Request<Body> {
        delete_project_at(format!("/api/v1/projects/{id}?delete_worktrees=true"))
    }

    fn delete_project_at(uri: String) -> Request<Body> {
        Request::builder()
            .method("DELETE")
            .uri(uri)
            .body(Body::empty())
            .unwrap()
    }

    fn router_with_project_engine(
        setup: impl FnOnce(&mut dux_core::engine::Engine),
    ) -> (dux_core::test_scratch::ScratchDir, axum::Router) {
        let tmp = dux_core::test_scratch::ScratchDir::new();
        let paths = crate::test_support::test_paths(tmp.path());
        std::fs::create_dir_all(&paths.worktrees_root).unwrap();
        std::fs::write(
            &paths.config_path,
            format!(
                "[[projects]]\nid = \"p1\"\npath = \"{}\"\nname = \"Project\"\n",
                tmp.path().to_string_lossy()
            ),
        )
        .unwrap();
        let store = dux_core::storage::SessionStore::open(&paths.sessions_db_path).unwrap();
        let now = chrono::Utc::now();
        store
            .create_session(&dux_core::model::AgentSession {
                id: "s1".to_string(),
                slot_tab_id: "s1-slot".to_string(),
                provider: dux_core::model::ProviderKind::new("claude"),
                title: None,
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
                        branch_name: "feature".to_string(),
                        initial_branch: "feature".to_string(),
                        branch_provenance: dux_core::model::BranchProvenance::CreatedByDux,
                        worktree_path: tmp.path().to_string_lossy().to_string(),
                    },
                ),
            })
            .unwrap();
        drop(store);
        let mut engine = crate::test_support::bootstrap_test_engine(&paths).unwrap();
        setup(&mut engine);
        let handle = crate::test_support::spawn_test_engine(engine, &tmp);
        (tmp, crate::server::router(handle))
    }

    /// A pull or a default-branch checkout of a project whose folder another
    /// action holds, the same action included, is in the way at once, in dux's
    /// sentence, and leaves no record behind, followed or not.
    #[tokio::test]
    async fn a_project_folder_action_while_the_folder_is_busy_is_in_the_way() {
        for (running, phrase) in [
            (dux_core::engine::ProjectFolderAction::Pull, "pulling"),
            (
                dux_core::engine::ProjectFolderAction::ChangeBaseBranch,
                "changing the base branch",
            ),
        ] {
            let mut records = None;
            let (_tmp, app) = router_with_project_engine(|engine| {
                let path = engine.projects[0].path.clone();
                init_repo_with_commit(Path::new(&path));
                engine.projects[0].path_missing = false;
                engine.mark_in_flight(dux_core::engine::InFlightKey::ProjectFolder {
                    path,
                    action: running,
                });
                records = Some(engine.operations.clone());
            });
            let records = records.unwrap();
            for action in ["pull", "checkout-default"] {
                for query in ["", "?operation=1"] {
                    let uri = format!("/api/v1/projects/p1/{action}{query}");
                    let resp = app
                        .clone()
                        .oneshot(Request::post(&uri).body(Body::empty()).unwrap())
                        .await
                        .unwrap();
                    let status = resp.status();
                    let reason = resp.headers().get(dux_core::answer::REASON_HEADER).cloned();
                    let body = json_body(resp).await;
                    assert_eq!(
                        (status, reason),
                        (
                            axum::http::StatusCode::CONFLICT,
                            Some(axum::http::HeaderValue::from_static("in-the-way"))
                        ),
                        "{uri}: {body}"
                    );
                    assert_eq!(
                        body["message"],
                        format!(
                            "dux is already {phrase} for project \"Project\". Wait for it to \
                             finish; its result will say where the project's worktrees branch \
                             from."
                        ),
                        "{uri}"
                    );
                    assert!(records.is_empty(), "{uri} left a record: {records:?}");
                }
            }
        }
    }

    fn router_with_launching_project_session() -> (dux_core::test_scratch::ScratchDir, axum::Router)
    {
        router_with_project_engine(|engine| {
            engine.mark_in_flight(dux_core::engine::InFlightKey::AgentLaunch(
                engine
                    .slot_tab_id_of(dux_core::ids::SessionIdRef::new("s1"))
                    .to_owned(),
            ));
        })
    }

    /// The removal route held by a followed change to `p1`, as a browser or the
    /// command line would leave it.
    fn router_with_p1_held_by_an_operation() -> (dux_core::test_scratch::ScratchDir, axum::Router) {
        use dux_core::engine::InFlightKey;
        use dux_core::operations::{Hold, OperationKind};
        router_with_project_engine(|engine| {
            engine.open_operation("op-remove", OperationKind::ProjectRemove);
            engine
                .operations
                .admit(
                    Some("op-remove"),
                    &[],
                    &[Hold::exclusive(InFlightKey::Project("p1".to_string()))],
                )
                .expect("hold p1");
        })
    }

    /// A terminal whose shell dux cannot launch is dux's own failure, not a
    /// refusal of what was asked.
    #[tokio::test]
    async fn a_terminal_whose_shell_cannot_be_launched_is_a_failure() {
        let (_tmp, app) = router_with_project_engine(|engine| {
            engine.config.terminal.command = "/nonexistent/dux-test-dir/cat".to_string();
        });
        for uri in ["/api/v1/projects/p1/terminals", "/api/v1/terminals"] {
            let response = app
                .clone()
                .oneshot(
                    Request::builder()
                        .method("POST")
                        .uri(uri)
                        .body(Body::empty())
                        .unwrap(),
                )
                .await
                .unwrap();
            assert_eq!(
                response.status(),
                axum::http::StatusCode::INTERNAL_SERVER_ERROR,
                "{uri}"
            );
            assert_eq!(
                response
                    .headers()
                    .get(dux_core::answer::REASON_HEADER)
                    .and_then(|value| value.to_str().ok()),
                Some(dux_core::answer::Reason::Failed.token()),
                "{uri}"
            );
        }
    }

    #[tokio::test]
    async fn a_project_removal_in_the_way_of_an_operation_is_stated_in_the_header() {
        let (_tmp, app) = router_with_p1_held_by_an_operation();

        let response = app.oneshot(delete_project_req("p1")).await.unwrap();

        assert_eq!(response.status(), axum::http::StatusCode::CONFLICT);
        assert_eq!(
            response
                .headers()
                .get(dux_core::answer::REASON_HEADER)
                .and_then(|value| value.to_str().ok()),
            Some(dux_core::answer::Reason::InTheWay.token())
        );
        let body = axum::body::to_bytes(response.into_body(), usize::MAX)
            .await
            .unwrap();
        let body = String::from_utf8_lossy(&body);
        assert!(
            body.contains("Another change is still running here"),
            "{body}"
        );
        assert!(body.contains("op-remove"), "{body}");
    }

    /// A removal that took the project out of the session database and could
    /// not update `config.toml` is answered as saved in one and not the other.
    #[tokio::test]
    async fn a_removal_config_toml_could_not_follow_is_half_saved() {
        let (_tmp, app) = router_with_project_engine(|engine| {
            std::fs::remove_file(&engine.paths.config_path).unwrap();
            std::fs::create_dir(&engine.paths.config_path).unwrap();
        });

        let response = app.clone().oneshot(delete_project_req("p1")).await.unwrap();

        assert_eq!(
            response.status(),
            axum::http::StatusCode::INTERNAL_SERVER_ERROR
        );
        assert_eq!(
            response
                .headers()
                .get(dux_core::answer::REASON_HEADER)
                .and_then(|value| value.to_str().ok()),
            Some(dux_core::answer::Reason::HalfSaved.token())
        );
        let operation = response
            .headers()
            .get(dux_core::client::stated::OPERATION_HEADER)
            .and_then(|value| value.to_str().ok())
            .expect("the record the removal ended is named")
            .to_string();
        let body = json_body(response).await;
        assert!(
            body["message"]
                .as_str()
                .is_some_and(|m| m.contains("updating config.toml failed")),
            "{body}"
        );
        let record = app
            .oneshot(
                Request::builder()
                    .uri(format!("/api/v1/operations/{operation}"))
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(record.status(), axum::http::StatusCode::OK);
        let record = json_body(record).await;
        assert_eq!(record["kind"], "project.remove", "{record}");
        assert_eq!(
            record["removed"],
            serde_json::json!(["p1", "s1"]),
            "{record}"
        );
    }

    #[tokio::test]
    async fn project_delete_reports_a_launch_refusal_as_conflict() {
        let (_tmp, app) = router_with_launching_project_session();

        let response = app
            .oneshot(delete_project_and_worktrees_req("p1"))
            .await
            .unwrap();

        assert_eq!(response.status(), axum::http::StatusCode::CONFLICT);
        let body = axum::body::to_bytes(response.into_body(), usize::MAX)
            .await
            .unwrap();
        assert!(String::from_utf8_lossy(&body).contains("still launching"));
    }

    /// A declined removal is answered with the engine's sentence and the parts
    /// it was built from, so the browser draws the project's name as a chip.
    #[tokio::test]
    async fn a_declined_removal_keeps_the_names_of_its_sentence() {
        let (_tmp, app) = router_with_launching_project_session();

        let response = app.oneshot(delete_project_req("p1")).await.unwrap();

        assert_eq!(response.status(), axum::http::StatusCode::CONFLICT);
        let body = json_body(response).await;
        assert_eq!(
            body["message"],
            "Cannot remove project \"Project\" while an agent tab is still launching. Wait a \
             moment, then try again.",
            "{body}"
        );
        assert_eq!(
            body["segments"],
            serde_json::json!([
                "Cannot remove project ",
                { "name": "Project", "quoted": true },
                " while an agent tab is still launching. Wait a moment, then try again.",
            ]),
            "{body}"
        );
    }

    #[tokio::test]
    async fn delete_project_with_worktrees_flag_removes_the_project_and_keeps_the_source_checkout()
    {
        // The `?delete_worktrees=true` branch routes to `DeleteProject`, which
        // removes the agents' worktrees but must never touch the source checkout.
        // With no agents there is nothing to remove, so this asserts the route is
        // wired (204, project gone) and the safety property (source dir intact).
        let repo = tempfile::tempdir().unwrap();
        init_repo_with_commit(repo.path());
        let path = repo.path().to_string_lossy().to_string();

        let (_tmp, app) = router_no_auth();
        let id = add_project_and_id(&app, &path).await;

        let resp = app
            .clone()
            .oneshot(delete_project_and_worktrees_req(&id))
            .await
            .unwrap();
        assert_eq!(resp.status(), axum::http::StatusCode::NO_CONTENT);
        assert!(
            repo.path().join(".git").exists(),
            "the source checkout must survive a project delete"
        );

        // Followed as an operation, the deletion's record finishes with its
        // final and names the project it removed.
        let other = tempfile::tempdir().unwrap();
        init_repo_with_commit(other.path());
        let other_id = add_project_and_id(&app, &other.path().to_string_lossy()).await;
        let resp = app
            .clone()
            .oneshot(
                Request::builder()
                    .method("DELETE")
                    .uri(format!(
                        "/api/v1/projects/{other_id}?delete_worktrees=true&operation=1"
                    ))
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        let record = followed_outcome(&app, resp).await;
        assert_eq!(record["kind"], "project.remove");
        assert_eq!(record["state"], "succeeded");
        assert_eq!(record["removed"], serde_json::json!([other_id]));
        assert!(
            record["message"]
                .as_str()
                .unwrap()
                .starts_with("Deleted project "),
            "{record}"
        );
    }

    #[tokio::test]
    async fn a_record_kept_for_no_time_still_answers_its_change_whole() {
        // With `operation_retention_seconds = 0` a finished record is forgotten
        // the moment anything looks, so the reply has to carry the record as
        // the change left it rather than read it back.
        let tmp = dux_core::test_scratch::ScratchDir::new();
        let paths = crate::test_support::test_paths(tmp.path());
        std::fs::create_dir_all(&paths.worktrees_root).unwrap();
        let mut engine = crate::test_support::bootstrap_test_engine(&paths).unwrap();
        engine.config.server.operation_retention_seconds = 0;
        let handle = crate::test_support::spawn_test_engine(engine, &tmp);
        let app = crate::server::router(handle);

        let repo = dux_core::test_scratch::ScratchDir::new();
        init_repo_with_commit(repo.path());
        let resp = app
            .oneshot(
                Request::builder()
                    .method("POST")
                    .uri("/api/v1/projects?operation=1")
                    .header("content-type", "application/json")
                    .body(Body::from(format!(
                        r#"{{"path":{}}}"#,
                        serde_json::to_string(&repo.path().to_string_lossy()).unwrap()
                    )))
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(resp.status(), axum::http::StatusCode::ACCEPTED);
        let record = json_body(resp).await;
        assert_eq!(record["kind"], "project.add");
        assert_eq!(record["state"], "succeeded");
        assert_eq!(record["created"].as_array().map(Vec::len), Some(1));
    }

    #[tokio::test]
    async fn plain_delete_removes_the_project_and_keeps_worktrees() {
        // The default DELETE (no flag) routes to `RemoveProject` and returns 204.
        let repo = tempfile::tempdir().unwrap();
        init_repo_with_commit(repo.path());
        let path = repo.path().to_string_lossy().to_string();

        let (_tmp, app) = router_no_auth();
        let id = add_project_and_id(&app, &path).await;

        let resp = app.clone().oneshot(delete_project_req(&id)).await.unwrap();
        assert_eq!(resp.status(), axum::http::StatusCode::NO_CONTENT);
        assert!(repo.path().join(".git").exists());

        let other = tempfile::tempdir().unwrap();
        init_repo_with_commit(other.path());
        let other_id = add_project_and_id(&app, &other.path().to_string_lossy()).await;
        let resp = app
            .clone()
            .oneshot(
                Request::builder()
                    .method("DELETE")
                    .uri(format!("/api/v1/projects/{other_id}?operation=1"))
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        let record = followed_outcome(&app, resp).await;
        assert_eq!(record["state"], "succeeded");
        assert_eq!(record["removed"], serde_json::json!([other_id]));
    }

    #[tokio::test]
    async fn create_initial_commit_works_on_a_bare_repo_over_rest() {
        let repo = dux_core::test_scratch::ScratchDir::new();
        let run = |args: &[&str]| {
            assert!(
                dux_core::test_git::fixture_git()
                    .args(args)
                    .current_dir(repo.path())
                    .output()
                    .unwrap()
                    .status
                    .success()
            );
        };
        run(&["init", "--bare", "-q", "-b", "main"]);
        run(&["config", "user.email", "t@example.com"]);
        run(&["config", "user.name", "Test"]);
        let path = repo.path().to_string_lossy().to_string();

        let (_tmp, app) = router_no_auth();
        let resp = app
            .clone()
            .oneshot(post_add_with_initial_commit(&path))
            .await
            .unwrap();
        let record = followed_outcome(&app, resp).await;
        assert_eq!(record["state"], "succeeded", "{record}");
        assert!(dux_core::git::repo_has_commits(repo.path()));
    }

    #[tokio::test]
    async fn malformed_json_on_project_env_reorder_and_base_branch_answers_invalid() {
        let (_tmp, app) = router_no_auth();
        for (method, uri) in [
            ("PUT", "/api/v1/projects/p1/env/FOO"),
            ("POST", "/api/v1/projects/reorder"),
            ("POST", "/api/v1/projects/p1/base-branch"),
        ] {
            let resp = app
                .clone()
                .oneshot(
                    Request::builder()
                        .method(method)
                        .uri(uri)
                        .header("content-type", "application/json")
                        .body(Body::from("{bad"))
                        .unwrap(),
                )
                .await
                .unwrap();
            assert_eq!(resp.status(), axum::http::StatusCode::BAD_REQUEST, "{uri}");
            assert_eq!(
                resp.headers()
                    .get(dux_core::answer::REASON_HEADER)
                    .and_then(|v| v.to_str().ok()),
                Some("invalid"),
                "{uri}"
            );
            let body = json_body(resp).await;
            assert_eq!(body["error"], "invalid", "{uri}: {body}");
        }
    }
}
