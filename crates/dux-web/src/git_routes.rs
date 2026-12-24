//! HTTP endpoints for mutating git operations: stage, unstage, discard, commit,
//! push, and pull. Project-scoped git actions live in [`crate::project_actions`].
//!
//! These are request/response, so the web UI gets real completion and errors. After
//! a mutation each handler refreshes the changed-files cache, which emits a
//! `session.changes` event on `/ws/events`. `refresh-changes` mutates nothing and
//! only performs that same refresh, so a change dux did not make through these
//! routes can be picked up without waiting for the poll.
//!
//! Every handler runs git off the engine actor thread and off the async reactor.
//! File-path ops pre-validate that the path is one git tracks in the worktree:
//! `changed_files` returns only worktree-relative paths inside the tree, so
//! membership proves both, and it accepts deleted files, which appear in status.
//!
//! Any client that can reach the address can commit, push and discard in every
//! worktree: the Host allowlist and same-origin check are not authentication.

use std::path::{Path, PathBuf};

use axum::{
    Json, Router,
    extract::State,
    http::{HeaderMap, StatusCode},
    response::{IntoResponse, Response},
    routing::post,
};
use dux_core::answer::{Reason, Subject};
use dux_core::engine::RowChange;
use dux_core::operations::OperationKind;
use dux_core::prose::Prose;
use dux_core::wire::WireCommand;
use serde::Deserialize;

use crate::answer::{Answer, task_failed};
use crate::rest_common::{
    DuxJson, DuxPath as ApiPath, DuxQuery, OperationQuery, RouteRejection, id_within_bound,
    scope_from_headers, unknown_session,
};
use crate::server::AppState;

#[derive(Deserialize)]
struct FileOp {
    path: String,
}

/// The discard body: the path, and what the user confirmed the row was (`"file"`
/// or a folder's wire kind), plus a directory's confirmed file count.
#[derive(Deserialize)]
struct DiscardOp {
    path: String,
    #[serde(default)]
    kind: Option<String>,
    #[serde(default)]
    files: Option<usize>,
}

impl DiscardOp {
    fn confirmed(&self) -> Option<dux_core::git::ConfirmedEntry> {
        match self.kind.as_deref() {
            Some("file") => Some(dux_core::git::ConfirmedEntry::File),
            Some("directory") => self
                .files
                .map(|files| dux_core::git::ConfirmedEntry::Folder { files }),
            Some("nested_repository") => Some(dux_core::git::ConfirmedEntry::Repository),
            _ => None,
        }
    }
}

/// A batch of worktree-relative paths for the stage-files and unstage-files
/// routes.
#[derive(Deserialize)]
struct FilesOp {
    paths: Vec<String>,
}

/// What a batch route answers with: the paths it acted on and those no longer in the
/// section it validates against; one stale path never takes the batch down.
#[derive(serde::Serialize)]
struct BatchResult {
    done: Vec<String>,
    refused: Vec<String>,
    /// For a path in `refused` that was refused for a reason of its own rather
    /// than for having left the list, the sentence that says why. Omitted when empty.
    #[serde(skip_serializing_if = "std::collections::BTreeMap::is_empty")]
    reasons: std::collections::BTreeMap<String, String>,
    /// What a stage batch left out on purpose (zero for an unstage batch).
    #[serde(flatten)]
    left_out: LeftOut,
}

/// Maximum number of paths one batch may name. A repository can hold tens of
/// thousands of individually changed files, so the cap keeps one request bounded.
const MAX_BATCH_PATHS: usize = 2_000;

/// Body cap for the batch routes. Comfortably holds `MAX_BATCH_PATHS` long
/// paths and stops a client streaming a multi-megabyte body at them.
const MAX_BATCH_BODY_BYTES: usize = 1024 * 1024;

#[derive(Deserialize)]
struct CommitOp {
    message: String,
}

/// Maximum number of Unicode scalar values in a commit message. Git accepts up to
/// `ARG_MAX`, but 64 KiB is generous and guards against a runaway client.
const MAX_COMMIT_MSG_LEN: usize = 65_536;

/// The git-mutation routes, path-keyed on the session id, which `id_within_bound`
/// validates and each handler resolves to a worktree at its top.
pub fn routes() -> Router<AppState> {
    let prefix = "/api/v1/sessions/{id}/git";
    Router::new()
        .route(&format!("{prefix}/stage"), post(stage))
        .route(&format!("{prefix}/unstage"), post(unstage))
        .route(
            &format!("{prefix}/stage-files"),
            post(stage_files).layer(axum::extract::DefaultBodyLimit::max(MAX_BATCH_BODY_BYTES)),
        )
        .route(
            &format!("{prefix}/unstage-files"),
            post(unstage_files).layer(axum::extract::DefaultBodyLimit::max(MAX_BATCH_BODY_BYTES)),
        )
        .route(&format!("{prefix}/discard"), post(discard))
        .route(&format!("{prefix}/commit"), post(commit))
        .route(&format!("{prefix}/push"), post(push))
        .route(&format!("{prefix}/pull"), post(pull))
        .route(&format!("{prefix}/refresh-changes"), post(refresh_changes))
}

/// Recompute a session's changed files now: the engine call refreshes the lists
/// the engine serves, and the invalidate makes the next GET recompute the REST cache.
pub(crate) fn refresh_changed_files_now(state: &AppState, session_id: String, worktree: &Path) {
    state
        .engine
        .refresh_changed_files(worktree.to_string_lossy().into_owned());
    // Emits `session.changes`, so subscribers re-GET without waiting for the poll.
    state.changes.invalidate(session_id);
}

pub(crate) fn session_missing_or_deleting(state: &AppState, session_id: String) -> RouteRejection {
    // An agent a delete took off the list while it still runs is not unknown:
    // the change in the way is named.
    match state
        .engine
        .operations()
        .holder_of(&dux_core::engine::InFlightKey::Agent(session_id))
    {
        Some(in_the_way) => {
            crate::rest_common::refusal(crate::engine_actor::WireError::of(&in_the_way.into()))
                .into()
        }
        None => unknown_session().into(),
    }
}

pub(crate) async fn resolve_worktree(
    state: &AppState,
    session_id: String,
) -> Result<PathBuf, RouteRejection> {
    match state.engine.session_worktree(session_id.clone()).await {
        Ok(Some(w)) => Ok(PathBuf::from(w)),
        Err(unanswered) => Err(unanswered.into_response().into()),
        Ok(None) => Err(session_missing_or_deleting(state, session_id)),
    }
}

async fn resolve_session_git_access(
    state: &AppState,
    session_id: String,
) -> Result<dux_core::engine::SessionGitAccess, RouteRejection> {
    match state.engine.session_git_access(session_id.clone()).await {
        Ok(Some(access)) => Ok(access),
        Ok(None) => Err(session_missing_or_deleting(state, session_id)),
        Err(unanswered) => Err(unanswered.into_response().into()),
    }
}

fn quiet_changes_refusal(access: &dux_core::engine::SessionGitAccess) -> RouteRejection {
    let prose = access.quiet_reason_prose().unwrap_or_else(|| {
        dux_core::prose::Prose::new().text(
            "Cannot work with git in this folder. Check that the folder is a git repository and \
             try again.",
        )
    });
    crate::answer::Answer::prose(dux_core::answer::Reason::Refused, prose)
        .into_response()
        .into()
}

/// Resolve the directory the editor may root at for an agent. Refused with `422`
/// when the directory is out of reach, gone or a folder dux cannot confirm it made, and
/// deliberately not gated on the repository verdict.
pub(crate) async fn resolve_editor_worktree(
    state: &AppState,
    session_id: String,
) -> Result<PathBuf, RouteRejection> {
    match state
        .engine
        .session_out_of_reach_reason(session_id.clone())
        .await
    {
        Ok(Some(prose)) => {
            return Err(
                crate::answer::Answer::prose(dux_core::answer::Reason::Refused, prose)
                    .into_response()
                    .into(),
            );
        }
        Ok(None) => {}
        Err(unanswered) => return Err(unanswered.into_response().into()),
    }
    resolve_worktree(state, session_id).await
}

/// What kind of directory a changes-panel read route operates on.
pub(crate) enum ChangesDirectory {
    /// A managed worktree or a standalone folder that is a git repository root,
    /// with what git must find there before a read runs git in it.
    Git(PathBuf, dux_core::engine::FolderCheck),
    /// A standalone folder created by dux that has no git repository.
    PlainFolder(PathBuf),
}

/// Resolve the directory a changes-panel read route works in: a git working copy,
/// a dux-created standalone folder with no repository, or `422 refused` with its sentence.
pub(crate) async fn resolve_changes_directory(
    state: &AppState,
    session_id: String,
) -> Result<ChangesDirectory, RouteRejection> {
    let access = resolve_session_git_access(state, session_id).await?;
    if access.changes_panel_works()
        && let Some(check) = access.folder_check()
    {
        return Ok(ChangesDirectory::Git(
            access.directory().to_path_buf(),
            check.clone(),
        ));
    }
    if access.lists_plain_folder() {
        return Ok(ChangesDirectory::PlainFolder(
            access.directory().to_path_buf(),
        ));
    }
    Err(quiet_changes_refusal(&access))
}

/// The directory a git-mutation route writes in, gated on the engine's mutation
/// predicate, with what git must find there before the write: a read-only or
/// plain-folder view refuses git mutations with `422 refused`.
pub(crate) async fn resolve_mutation_worktree(
    state: &AppState,
    session_id: String,
) -> Result<(PathBuf, dux_core::engine::FolderCheck), RouteRejection> {
    let access = resolve_session_git_access(state, session_id).await?;
    if access.mutations_allowed()
        && let Some(check) = access.folder_check()
    {
        return Ok((access.directory().to_path_buf(), check.clone()));
    }
    Err(quiet_changes_refusal(&access))
}

/// `op` behind `check`: git confirms, in the same work and before `op` runs,
/// that the folder is still what the agent's verdict says; when it is not,
/// nothing runs and the refusal is `422 refused` in the agent kind's words.
fn checked<T>(
    check: dux_core::engine::FolderCheck,
    doing: &'static str,
    op: impl FnOnce() -> anyhow::Result<T>,
) -> impl FnOnce() -> anyhow::Result<T> {
    move || {
        confirm(&check, doing)?;
        op()
    }
}

/// [`dux_core::engine::FolderCheck::confirm`], its refusal `422 refused` through
/// [`git_error_response`].
fn confirm(check: &dux_core::engine::FolderCheck, doing: &str) -> anyhow::Result<()> {
    check
        .confirm(doing)
        .map_err(|refused| anyhow::Error::new(dux_core::git::Refusal::from(refused)))
}

pub(crate) use crate::rest_common::Landing;

/// `Retry-After` seconds carried when git's `index.lock` is held by another git process.
const INDEX_LOCK_RETRY_AFTER_SECS: u64 = 2;

/// Reject a path that is not a plain path or not a changed file git tracks in this
/// worktree, so a route never acts on an arbitrary filesystem path.
async fn validate_changed_path(
    worktree: &Path,
    path: &str,
    verb: &str,
) -> Result<(), RouteRejection> {
    if path.is_empty() {
        return Err(Answer::new(
            Reason::Invalid,
            format!("Name a file path inside this working copy to {verb}."),
        )
        .field("path")
        .into_response()
        .into());
    }
    if !dux_core::model::is_lexically_normal_path(path) {
        return Err(Answer::prose(
            Reason::Invalid,
            Prose::new()
                .text(format!("Cannot {verb} "))
                .name(path)
                .text(
                    " because it is not a plain path inside this working copy. Choose a changed \
                     file from the list and try again.",
                ),
        )
        .field("path")
        .into_response()
        .into());
    }
    let wt = worktree.to_path_buf();
    let p = path.to_string();
    let checked = tokio::task::spawn_blocking(move || {
        let result =
            dux_core::git::changed_files_for_decisions(&wt).and_then(|(staged, unstaged)| {
                use dux_core::git::{ChangesSide, rows_answering};
                let asked = [p.clone()];
                let on_staged =
                    rows_answering(&wt, &staged, ChangesSide::Staged, &asked)?.contains(&p);
                let on_unstaged = if on_staged {
                    false
                } else {
                    rows_answering(&wt, &unstaged, ChangesSide::Unstaged, &asked)?.contains(&p)
                };
                Ok(on_staged || on_unstaged)
            });
        result.map_err(|e| (e, std::fs::canonicalize(&wt).ok()))
    })
    .await;
    match checked {
        Ok(Ok(true)) => Ok(()),
        Ok(Ok(false)) => Err(Answer::prose(
            Reason::Changed,
            Prose::new().text("File ").name(path).text(
                " is not changed in this working copy any more. Refresh the changes and try again.",
            ),
        )
        .subject(Subject::File)
        .into_response()
        .into()),
        Ok(Err((e, canonical))) => Err(git_error_response(
            "read this worktree's changed files",
            worktree,
            &e,
            canonical.as_deref(),
        )),
        Err(e) => Err(task_failed("check the changed files", &e)
            .into_response()
            .into()),
    }
}

/// The first steps of every git change a route makes: the session's worktree, this
/// request's turn in its lane, and a hold on it for `what`.
async fn begin_git_change(
    state: &AppState,
    session_id: String,
    kind: dux_core::worktree_ops::WorktreeOpKind,
    what: &str,
) -> Result<
    (
        PathBuf,
        dux_core::changes_lane::Turn,
        dux_core::worktree_ops::WorktreeOpGuard,
        dux_core::engine::DrivenFolders,
        dux_core::engine::FolderCheck,
    ),
    RouteRejection,
> {
    let row = RowChange::Agent(session_id.clone());
    let (worktree, check) = resolve_mutation_worktree(state, session_id).await?;
    let turn = lane_turn(&worktree).await?;
    let (hold, folders) =
        crate::rest_common::hold_root_answered(state, &row, &worktree, kind, what).await?;
    Ok((worktree, turn, hold, folders, check))
}

/// [`begin_git_change`] for a change to a session's files.
async fn begin_files_change(
    state: &AppState,
    session_id: String,
) -> Result<
    (
        PathBuf,
        dux_core::changes_lane::Turn,
        dux_core::worktree_ops::WorktreeOpGuard,
        dux_core::engine::DrivenFolders,
        dux_core::engine::FolderCheck,
    ),
    RouteRejection,
> {
    begin_git_change(
        state,
        session_id,
        dux_core::worktree_ops::WorktreeOpKind::GitChange,
        "change files in it",
    )
    .await
}

/// Take this request's place in `worktree`'s lane and wait for its turn, taken as the
/// request arrives so every check sees the tree earlier changes left.
async fn lane_turn(worktree: &Path) -> Result<dux_core::changes_lane::Turn, RouteRejection> {
    let ticket = dux_core::changes_lane::ticket(worktree);
    tokio::task::spawn_blocking(move || ticket.wait())
        .await
        .map_err(|e| {
            task_failed("wait for the worktree", &e)
                .into_response()
                .into()
        })
}

fn git_error_response(
    action: &str,
    worktree: &Path,
    e: &anyhow::Error,
    canonical: Option<&Path>,
) -> RouteRejection {
    if let Some(refusal) = e.downcast_ref::<dux_core::git::Refusal>() {
        let prose = refusal.redacted(worktree, canonical);
        let answer = match refusal.kind() {
            dux_core::git::RefusalKind::Refused => Answer::prose(Reason::Refused, prose),
            dux_core::git::RefusalKind::Changed => {
                Answer::prose(Reason::Changed, prose).subject(Subject::File)
            }
        };
        return answer.into_response().into();
    }
    if let Some(index_locked) = e.downcast_ref::<dux_core::git::IndexLocked>() {
        dux_core::logger::warn(&format!("[web] could not {action}: {e:#}"));
        let note = index_locked.redacted_note(worktree, canonical);
        let mut prose = Prose::new().text(format!("Could not {action}. "));
        for seg in note.into_segments() {
            match seg {
                dux_core::prose::ProseSegment::Text(text) => prose.push_text(text),
                dux_core::prose::ProseSegment::Name { name, quoted: true } => {
                    prose.push_quoted(name);
                }
                dux_core::prose::ProseSegment::Name {
                    name,
                    quoted: false,
                } => prose.push_name(name),
            }
        }
        return Answer::prose(Reason::InTheWay, prose)
            .retry_after(INDEX_LOCK_RETRY_AFTER_SECS)
            .into_response()
            .into();
    }
    dux_core::logger::warn(&format!("[web] could not {action}: {e:#}"));
    let reason = dux_core::git::failure_reason_redacted(e, worktree, canonical);
    let mut prose = Prose::new()
        .text(format!("Could not {action}. "))
        .then(reason);
    // A known cause already says what to do about it.
    if e.downcast_ref::<dux_core::git::KnownCause>().is_none() {
        prose = prose.text(" Fix the error and try again.");
    }
    Answer::prose(Reason::Failed, prose).into_response().into()
}

/// Run a blocking git closure off the reactor, mapping its result to a response error.
/// `action` prefixes git's own message, and the worktree path is stripped as tidiness.
async fn run_git<F, T>(
    action: &'static str,
    worktree: &Path,
    hold: dux_core::worktree_ops::WorktreeOpGuard,
    turn: dux_core::changes_lane::Turn,
    op: F,
) -> Result<T, RouteRejection>
where
    F: FnOnce() -> anyhow::Result<T> + Send + 'static,
    T: Send + 'static,
{
    let worktree = worktree.to_path_buf();
    let wt = worktree.clone();
    // The hold and the lane turn ride into the blocking task: a client that disconnects
    // must not release the worktree, or let the next change start, while git still runs.
    match tokio::task::spawn_blocking(move || {
        let _hold = hold;
        let _turn = turn;
        op().map_err(|e| (e, std::fs::canonicalize(&wt).ok()))
    })
    .await
    {
        Ok(Ok(value)) => Ok(value),
        // Something lives where the operation would delete: a conflict, named in the sentence.
        Ok(Err((e, _))) if e.downcast_ref::<dux_core::destructive::Refused>().is_some() => {
            Err(Answer::new(Reason::InTheWay, e.to_string())
                .into_response()
                .into())
        }
        Ok(Err((e, canonical))) => Err(git_error_response(
            action,
            &worktree,
            &e,
            canonical.as_deref(),
        )),
        Err(e) => Err(task_failed(action, &e).into_response().into()),
    }
}

/// [`run_git`] for an operation whose destructive clearance returns a reason and structured prose.
#[cfg(test)]
async fn run_git_with_clearance<F, T>(
    action: &'static str,
    worktree: &Path,
    hold: dux_core::worktree_ops::WorktreeOpGuard,
    turn: dux_core::changes_lane::Turn,
    op: F,
) -> Result<T, RouteRejection>
where
    F: FnOnce(&mut Option<(Reason, Prose)>) -> anyhow::Result<T> + Send + 'static,
    T: Send + 'static,
{
    run_clearing(action, worktree, move |refused| {
        let _held = (hold, turn);
        op(refused)
    })
    .await
}

/// [`run_git_with_clearance`] for an operation that holds the worktree and its
/// turn in the lane itself, until git has ended.
async fn run_clearing<F, T>(
    action: &'static str,
    worktree: &Path,
    op: F,
) -> Result<T, RouteRejection>
where
    F: FnOnce(&mut Option<(Reason, Prose)>) -> anyhow::Result<T> + Send + 'static,
    T: Send + 'static,
{
    let worktree = worktree.to_path_buf();
    let wt = worktree.clone();
    match tokio::task::spawn_blocking(move || {
        let mut refused = None;
        let res = op(&mut refused);
        res.map_err(|e| (e, refused, std::fs::canonicalize(&wt).ok()))
    })
    .await
    {
        Ok(Ok(value)) => Ok(value),
        Ok(Err((e, refused, _)))
            if e.downcast_ref::<dux_core::destructive::Refused>().is_some() =>
        {
            let answer = match refused {
                Some((reason, prose)) => Answer::prose(reason, prose),
                None => Answer::new(Reason::InTheWay, e.to_string()),
            };
            Err(answer.into_response().into())
        }
        Ok(Err((e, _, canonical))) => Err(git_error_response(
            action,
            &worktree,
            &e,
            canonical.as_deref(),
        )),
        Err(e) => Err(task_failed(action, &e).into_response().into()),
    }
}

// ── File-path ops (stage / unstage / discard) ────────────────────────────────

async fn stage(
    State(state): State<AppState>,
    ApiPath(id): ApiPath<String>,
    DuxJson(op): DuxJson<FileOp>,
) -> Response {
    if !id_within_bound(&id) {
        return unknown_session();
    }
    let session_id = id.clone();
    let (worktree, turn, hold, _folders, check) = match begin_files_change(&state, id).await {
        Ok(begun) => begun,
        Err(r) => return r.into_response(),
    };
    if let Err(r) = validate_changed_path(&worktree, &op.path, "stage").await {
        return r.into_response();
    }
    // The refusal asks git and the filesystem, so it runs off the runtime.
    let wt = worktree.clone();
    let path = op.path.clone();
    match off_runtime(STAGE_ACTION, move || {
        dux_core::git::stage_refusal_prose(&wt, &path)
    })
    .await
    {
        Ok(None) => {}
        Ok(Some(prose)) => return Answer::prose(Reason::Refused, prose).into_response(),
        Err(r) => return r.into_response(),
    }
    // A folder is staged without the repositories inside it; the answer says how many it left out.
    let wt = worktree.clone();
    let paths = vec![op.path];
    let report = match run_git(
        STAGE_ACTION,
        &worktree,
        hold,
        turn,
        checked(check, STAGE_ACTION, move || {
            dux_core::git::stage_with_report(&wt, &paths)
        }),
    )
    .await
    {
        Ok(report) => report,
        Err(r) => return r.into_response(),
    };
    refresh_changed_files_now(&state, session_id, &worktree);
    (StatusCode::OK, Json(LeftOut::from(report))).into_response()
}

/// What a stage left out of the index on purpose: the repositories inside a
/// staged folder, which `git add` would otherwise record as links.
#[derive(serde::Serialize, Default)]
struct LeftOut {
    left_out_repositories: usize,
    left_out_worktrees: usize,
}

impl From<dux_core::git::StageReport> for LeftOut {
    fn from(report: dux_core::git::StageReport) -> Self {
        Self {
            left_out_repositories: report.left_out_repositories,
            left_out_worktrees: report.left_out_worktrees,
        }
    }
}

async fn unstage(
    State(state): State<AppState>,
    ApiPath(id): ApiPath<String>,
    DuxJson(op): DuxJson<FileOp>,
) -> Response {
    if !id_within_bound(&id) {
        return unknown_session();
    }
    file_op(
        state,
        id,
        op.path,
        "unstage",
        "unstage the file",
        |wt, p| dux_core::git::unstage_file(&wt, &p),
    )
    .await
}

/// Whether `path` is untracked, derived from live git status rather than trusted from
/// the client. Its refusals are mapped by type to the shared answer scheme.
async fn classify_discard(
    worktree: &Path,
    path: String,
    check: dux_core::engine::FolderCheck,
) -> Result<bool, RouteRejection> {
    let wt = worktree.to_path_buf();
    match tokio::task::spawn_blocking(move || {
        confirm(&check, "discard the file's changes").map_err(|e| (e, None))?;
        dux_core::git::discard_classify(&wt, &path)
            .map_err(|e| (e, std::fs::canonicalize(&wt).ok()))
    })
    .await
    {
        Ok(Ok(untracked)) => Ok(untracked),
        Ok(Err((e, canonical))) => {
            if let Some(classified) = e.downcast_ref::<dux_core::git::DiscardClassifyError>() {
                let answer = match classified {
                    dux_core::git::DiscardClassifyError::InvalidPath(prose) => Answer::prose(
                        Reason::Invalid,
                        dux_core::git::redact_prose(prose, worktree, canonical.as_deref()),
                    )
                    .field("path"),
                    dux_core::git::DiscardClassifyError::NotChanged(prose) => Answer::prose(
                        Reason::Changed,
                        dux_core::git::redact_prose(prose, worktree, canonical.as_deref()),
                    )
                    .subject(Subject::File),
                    dux_core::git::DiscardClassifyError::Refused(prose) => Answer::prose(
                        Reason::Refused,
                        dux_core::git::redact_prose(prose, worktree, canonical.as_deref()),
                    ),
                };
                return Err(answer.into_response().into());
            }
            Err(git_error_response(
                "read this worktree's changed files",
                worktree,
                &e,
                canonical.as_deref(),
            ))
        }
        Err(e) => Err(task_failed("check the file to discard", &e)
            .into_response()
            .into()),
    }
}

/// A discard that failed, with the refusal that stopped it when one did.
struct DiscardFailed {
    error: anyhow::Error,
    refused: Option<(Reason, Prose)>,
}

impl std::fmt::Display for DiscardFailed {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        std::fmt::Display::fmt(&self.error, f)
    }
}

fn clear_discard_target<'a>(
    check: &'a dux_core::destructive::DestructiveCheck,
    claim: Option<&'a dux_core::worktree_ops::DestructiveClaim>,
    target: &Path,
    refused: &mut Option<(Reason, Prose)>,
) -> Result<dux_core::destructive::Cleared<'a>, dux_core::destructive::Refused> {
    let Some(claim) = claim else {
        let prose = Prose::new()
            .text("Could not delete ")
            .name(dux_core::home_path::shorten_home(target))
            .text(
                " because nothing confirmed it as a folder. Refresh the changes and delete it \
                 from its row.",
            );
        let plain = prose.plain();
        *refused = Some((Reason::Refused, prose));
        return Err(dux_core::destructive::Refused(plain));
    };
    check.clear_prose(&[claim], "delete").map_err(|prose| {
        let plain = prose.plain();
        *refused = Some((Reason::InTheWay, prose));
        dux_core::destructive::Refused(plain)
    })
}

async fn discard(
    State(state): State<AppState>,
    ApiPath(id): ApiPath<String>,
    DuxJson(op): DuxJson<DiscardOp>,
) -> Response {
    if !id_within_bound(&id) {
        return unknown_session();
    }
    let session_id = id.clone();
    let (worktree, turn, hold, folders, folder_check) = match begin_files_change(&state, id).await {
        Ok(begun) => begun,
        Err(r) => return r.into_response(),
    };
    // Discard deletes untracked files and restores tracked ones, so the server
    // derives which from live git status, never from the client.
    let untracked = match classify_discard(&worktree, op.path.clone(), folder_check.clone()).await {
        Ok(untracked) => untracked,
        Err(refusal) => return refusal.into_response(),
    };
    let wt = worktree.clone();
    let confirmed = op.confirmed();
    let path = op.path;
    // A folder or nested repository is deleted whole, so the discard claims it, asks
    // the occupancy question under the claim, and clears it right before the delete.
    let target = worktree.join(&path);
    if let Err(refusal) =
        crate::rest_common::refuse_destructive_landing_answered(folders, target.clone(), None).await
    {
        return refusal.into_response();
    }
    // A link at the path is removed whether it is untracked or stands where a tracked
    // file was, since the restore replaces it.
    let link = target.clone();
    let deletes_a_link =
        match off_runtime("check the file to discard", move || is_a_link(&link)).await {
            Ok(is_link) => is_link,
            Err(r) => return r.into_response(),
        };
    let needs_claim = matches!(
        confirmed,
        Some(
            dux_core::git::ConfirmedEntry::Folder { .. }
                | dux_core::git::ConfirmedEntry::Repository
        )
    ) || deletes_a_link;
    let claim = if needs_claim {
        match crate::rest_common::claim_destructive_target_answered(
            &state,
            target.clone(),
            "a changes-pane delete",
            "delete",
        )
        .await
        {
            Ok(claim) => Some(claim),
            Err(refusal) => return refusal.into_response(),
        }
    } else {
        None
    };
    let check = match state.engine.destructive_check(target.clone()).await {
        Ok(check) => check,
        Err(unanswered) => return unanswered.into_response(),
    };
    let tracking = if untracked {
        dux_core::git::FileTracking::Untracked
    } else {
        dux_core::git::FileTracking::Tracked
    };
    let files_deleted = match run_clearing(
        "discard the file's changes",
        &worktree,
        move |refused_prose| {
            confirm(&folder_check, "discard the file's changes")?;
            let guarded = check.clone();
            let bounded =
                guarded.unless_silent(dux_core::folder_wait::Doing::Discarding, None, move || {
                    let _held = (hold, turn);
                    let mut refused = None;
                    dux_core::git::discard_confirmed(&wt, &path, tracking, confirmed, || {
                        clear_discard_target(&check, claim.as_ref(), &target, &mut refused)
                    })
                    .map_err(|error| DiscardFailed { error, refused })
                });
            match bounded {
                Ok(Ok(files)) => Ok(files),
                Ok(Err(failed)) => {
                    *refused_prose = failed.refused;
                    Err(failed.error)
                }
                Err(silent) => {
                    let plain = silent.plain();
                    *refused_prose = Some((Reason::NoAnswer, silent));
                    Err(anyhow::Error::new(dux_core::destructive::Refused(plain)))
                }
            }
        },
    )
    .await
    {
        Ok(files) => files,
        Err(r) => return r.into_response(),
    };
    refresh_changed_files_now(&state, session_id, &worktree);
    // How many files actually went, which the browser reports rather than the count
    // its dialog showed.
    (
        StatusCode::OK,
        Json(serde_json::json!({ "files_deleted": files_deleted })),
    )
        .into_response()
}

/// Whether a link stands at `path` (the link itself, never what it leads to).
fn is_a_link(path: &std::path::Path) -> bool {
    std::fs::symlink_metadata(path).is_ok_and(|meta| meta.file_type().is_symlink())
}

/// Run a blocking check (git, the filesystem) off the async runtime; a task
/// that fails to finish is a `500 failed`.
async fn off_runtime<T: Send + 'static>(
    what: &'static str,
    work: impl FnOnce() -> T + Send + 'static,
) -> Result<T, RouteRejection> {
    tokio::task::spawn_blocking(work)
        .await
        .map_err(|e| task_failed(what, &e).into_response().into())
}

async fn stage_files(
    State(state): State<AppState>,
    ApiPath(id): ApiPath<String>,
    DuxJson(op): DuxJson<FilesOp>,
) -> Response {
    if !id_within_bound(&id) {
        return unknown_session();
    }
    files_op(state, id, op.paths, Section::Unstaged).await
}

async fn unstage_files(
    State(state): State<AppState>,
    ApiPath(id): ApiPath<String>,
    DuxJson(op): DuxJson<FilesOp>,
) -> Response {
    if !id_within_bound(&id) {
        return unknown_session();
    }
    files_op(state, id, op.paths, Section::Staged).await
}

/// Which changes-pane section a batch is validated against, which decides both
/// the git verb and what "no longer there" means.
#[derive(Clone, Copy)]
enum Section {
    Staged,
    Unstaged,
}

impl Section {
    fn word(self) -> &'static str {
        match self {
            Self::Staged => "staged",
            Self::Unstaged => "unstaged",
        }
    }

    fn action(self) -> &'static str {
        match self {
            Self::Staged => "unstage the files",
            Self::Unstaged => "stage the files",
        }
    }

    fn past(self) -> &'static str {
        match self {
            Self::Staged => "Unstaged",
            Self::Unstaged => "Staged",
        }
    }

    fn verb(self) -> &'static str {
        match self {
            Self::Staged => "unstage",
            Self::Unstaged => "stage",
        }
    }
}

/// Split a batch into the paths still in `section`, which git acts on, and the ones
/// that left it, which are refused. Repeats are dropped; a failed read is `500 failed`
/// (or `409 in-the-way` when the index is locked).
async fn partition_batch(
    worktree: &std::path::Path,
    paths: Vec<String>,
    section: Section,
    check: dux_core::engine::FolderCheck,
) -> Result<(Vec<String>, Vec<String>), RouteRejection> {
    let wt = worktree.to_path_buf();
    let requested = paths;
    let partition = tokio::task::spawn_blocking(move || {
        confirm(&check, section.action()).map_err(|e| (e, None))?;
        dux_core::git::changed_files_for_decisions(&wt)
            .and_then(|(staged, unstaged)| {
                let (live, side) = match section {
                    Section::Staged => (&staged, dux_core::git::ChangesSide::Staged),
                    Section::Unstaged => (&unstaged, dux_core::git::ChangesSide::Unstaged),
                };
                // One git call confirms every path inside a folded folder, so an ignored
                // or missing file there is refused rather than acted on.
                let answered = dux_core::git::rows_answering(&wt, live, side, &requested)?;
                let mut seen = std::collections::HashSet::new();
                let mut done = Vec::new();
                let mut refused = Vec::new();
                for path in requested {
                    if !seen.insert(path.clone()) {
                        continue;
                    }
                    // A file inside a folded folder is in the section when the folder is
                    // and git lists it there.
                    if answered.contains(&path) {
                        done.push(path);
                    } else {
                        refused.push(path);
                    }
                }
                Ok((done, refused))
            })
            .map_err(|e| (e, std::fs::canonicalize(&wt).ok()))
    })
    .await;
    match partition {
        Ok(Ok(split)) => Ok(split),
        Ok(Err((e, canonical))) => Err(git_error_response(
            "read this worktree's changed files",
            worktree,
            &e,
            canonical.as_deref(),
        )),
        Err(e) => Err(task_failed("read this worktree's changed files", &e)
            .into_response()
            .into()),
    }
}

/// Stages or unstages `batch` in one git call, refusing an unstageable path on its own
/// while the rest proceeds; if every path was refused, the first prose is `422 refused`.
async fn apply_batch(
    section: Section,
    worktree: &Path,
    batch: Vec<String>,
    (hold, turn, check): (
        dux_core::worktree_ops::WorktreeOpGuard,
        dux_core::changes_lane::Turn,
        dux_core::engine::FolderCheck,
    ),
) -> Result<dux_core::git::StagePartition, RouteRejection> {
    let wt = worktree.to_path_buf();
    let (partition, canonical) = run_git(
        section.action(),
        worktree,
        hold,
        turn,
        checked(check, section.action(), move || {
            let partition = match section {
                Section::Staged => dux_core::git::unstage_files(&wt, &batch).map(|()| {
                    dux_core::git::StagePartition {
                        staged: batch,
                        ..Default::default()
                    }
                }),
                Section::Unstaged => dux_core::git::stage_partitioned(&wt, &batch),
            }?;
            let canonical = if partition.staged.is_empty() {
                std::fs::canonicalize(&wt).ok()
            } else {
                None
            };
            Ok((partition, canonical))
        }),
    )
    .await?;
    if partition.staged.is_empty() {
        // Every path left was refused for a reason of its own: say the first.
        let prose = partition.refused.first().map_or_else(
            || {
                Prose::new().text(format!(
                    "Could not {} any of the selected files. Refresh the changes and try again.",
                    section.verb()
                ))
            },
            |(_, prose)| dux_core::git::redact_prose(prose, worktree, canonical.as_deref()),
        );
        return Err(Answer::prose(Reason::Refused, prose).into_response().into());
    }
    Ok(partition)
}

/// Stage or unstage a whole batch: one validating `git status` read, one git call, one
/// refresh, each path checked against its own section.
async fn files_op(
    state: AppState,
    session_id: String,
    paths: Vec<String>,
    section: Section,
) -> Response {
    if paths.is_empty() {
        return Answer::new(
            Reason::Invalid,
            "No files were named, so there is nothing to do. Select at least one file and try \
             again.",
        )
        .field("paths")
        .into_response();
    }
    if paths.len() > MAX_BATCH_PATHS {
        return Answer::new(
            Reason::TooLarge,
            format!(
                "{} files were named, which is more than the {MAX_BATCH_PATHS} one request may \
                 carry. Select fewer files, or filter the list and act on it in batches.",
                paths.len()
            ),
        )
        .field("paths")
        .into_response();
    }
    let (worktree, turn, hold, _folders, check) =
        match begin_files_change(&state, session_id.clone()).await {
            Ok(begun) => begun,
            Err(r) => return r.into_response(),
        };

    let (done, refused) =
        match partition_batch(&worktree, paths.clone(), section, check.clone()).await {
            Ok(split) => split,
            Err(refusal) => return refusal.into_response(),
        };
    if done.is_empty() {
        return Answer::prose(
            Reason::Changed,
            no_selected_files_left_prose(
                refused.len(),
                section,
                refused.first().map_or_default(String::as_str),
            ),
        )
        .subject(Subject::Paths)
        .into_response();
    }

    let partition = match apply_batch(section, &worktree, done.clone(), (hold, turn, check)).await {
        Ok(partition) => partition,
        Err(refusal) => return refusal.into_response(),
    };
    let mut refused = refused;
    let mut reasons = std::collections::BTreeMap::new();
    for (path, prose) in partition.refused {
        refused.push(path.clone());
        reasons.insert(path, prose.plain());
    }
    refresh_changed_files_now(&state, session_id, &worktree);
    let left_out = LeftOut::from(partition.report);
    if refused.is_empty() {
        return (
            StatusCode::OK,
            Json(BatchResult {
                done: partition.staged,
                refused,
                reasons,
                left_out,
            }),
        )
            .into_response();
    }
    let prose = partial_batch_prose(section, partition.staged.len(), &refused);
    let mut answer = Answer::prose(Reason::Refused, prose)
        .done([dux_core::answer::DonePart::Paths])
        .data("done", partition.staged)
        .data("refused", refused)
        .data("left_out_repositories", left_out.left_out_repositories)
        .data("left_out_worktrees", left_out.left_out_worktrees);
    if !reasons.is_empty() {
        answer = answer.data("reasons", reasons);
    }
    answer.into_response()
}

fn partial_batch_prose(section: Section, done_count: usize, refused: &[String]) -> Prose {
    let done_words = dux_core::model::count_words(done_count, "file", "files");
    if refused.len() == 1 {
        Prose::new()
            .text(format!(
                "{} {done_words}, but could not {} ",
                section.past(),
                section.verb()
            ))
            .name(&refused[0])
            .text(". Refresh the changes to see what remains.")
    } else {
        let refused_words = dux_core::model::count_words(refused.len(), "file", "files");
        Prose::new()
            .text(format!(
                "{} {done_words}, but {refused_words} could not be {}d, starting with ",
                section.past(),
                section.verb()
            ))
            .name(&refused[0])
            .text(". Refresh the changes to see what remains.")
    }
}

/// What the single-path stage route attempts, the words its failure uses.
const STAGE_ACTION: &str = "stage the file";

async fn file_op<F>(
    state: AppState,
    session_id: String,
    path: String,
    verb: &'static str,
    action: &'static str,
    op: F,
) -> Response
where
    F: FnOnce(PathBuf, String) -> anyhow::Result<()> + Send + 'static,
{
    let (worktree, turn, hold, _folders, check) =
        match begin_files_change(&state, session_id.clone()).await {
            Ok(begun) => begun,
            Err(r) => return r.into_response(),
        };
    if let Err(r) = validate_changed_path(&worktree, &path, verb).await {
        return r.into_response();
    }
    let wt = worktree.clone();
    if let Err(r) = run_git(
        action,
        &worktree,
        hold,
        turn,
        checked(check, action, move || op(wt, path)),
    )
    .await
    {
        return r.into_response();
    }
    refresh_changed_files_now(&state, session_id, &worktree);
    StatusCode::OK.into_response()
}

// ── Session-scoped ops (commit / push / pull) ────────────────────────────────

async fn commit(
    State(state): State<AppState>,
    ApiPath(id): ApiPath<String>,
    DuxJson(op): DuxJson<CommitOp>,
) -> Response {
    if !id_within_bound(&id) {
        return unknown_session();
    }
    // Length is a web payload bound, not a git semantic, so it stays a cheap
    // pre-check here rather than moving into the shared core preflight.
    if op.message.chars().count() > MAX_COMMIT_MSG_LEN {
        return Answer::new(
            Reason::Invalid,
            format!(
                "The commit message is over the {MAX_COMMIT_MSG_LEN}-character limit. Shorten it \
                 and try again."
            ),
        )
        .field("message")
        .into_response();
    }
    let session_id = id.clone();
    let (worktree, turn, hold, _folders, check) = match begin_git_change(
        &state,
        id,
        dux_core::worktree_ops::WorktreeOpKind::Commit,
        "commit in it",
    )
    .await
    {
        Ok(begun) => begun,
        Err(r) => return r.into_response(),
    };
    // The empty-message and nothing-staged refusals are the shared core preflight,
    // read against live git status, so neither reaches `git commit` and 500s.
    let wt = worktree.clone();
    let msg = op.message.clone();
    let preflight =
        match tokio::task::spawn_blocking(move || dux_core::git::commit_preflight(&wt, &msg)).await
        {
            Ok(p) => p,
            Err(e) => {
                return task_failed("check staged changes before committing", &e).into_response();
            }
        };
    match preflight {
        dux_core::git::CommitPreflight::EmptyMessage => {
            return Answer::new(
                Reason::Invalid,
                "The commit message is empty. Write a message describing the staged changes and \
                 try again.",
            )
            .field("message")
            .into_response();
        }
        dux_core::git::CommitPreflight::NothingStaged => {
            return Answer::new(Reason::Refused, dux_core::engine::COMMIT_NOTHING_STAGED)
                .into_response();
        }
        dux_core::git::CommitPreflight::Ready => {}
    }
    let wt = worktree.clone();
    let message = op.message;
    if let Err(r) = run_git(
        "commit the staged changes",
        &worktree,
        hold,
        turn,
        checked(check, "commit the staged changes", move || {
            dux_core::git::commit(&wt, &message).map(|_| ())
        }),
    )
    .await
    {
        return r.into_response();
    }
    refresh_changed_files_now(&state, session_id, &worktree);
    StatusCode::OK.into_response()
}

/// `POST /api/v1/sessions/:id/git/refresh-changes`: force the changed-files read now for
/// a change dux cannot see, such as one the user made in a terminal. It touches no file.
async fn refresh_changes(State(state): State<AppState>, ApiPath(id): ApiPath<String>) -> Response {
    if !id_within_bound(&id) {
        return unknown_session();
    }
    let session_id = id.clone();
    let access = match resolve_session_git_access(&state, id).await {
        Ok(access) => access,
        Err(resp) => return resp.into_response(),
    };
    if !access.changes_panel_works() && !access.lists_plain_folder() {
        return quiet_changes_refusal(&access).into_response();
    }
    let worktree = access.directory().to_path_buf();
    // Re-probe a standalone folder before invalidating so a `git init` or deleted
    // `.git` switches the pane on this refresh rather than waiting for the next poll.
    if !access.supports_branch_git() {
        let dir = worktree.clone();
        let looked = std::time::Instant::now();
        if let Ok(observed) =
            tokio::task::spawn_blocking(move || dux_core::git::folder_repo_status(&dir)).await
        {
            let _ = state
                .engine
                .record_folder_repo_status(session_id.clone(), observed, looked)
                .await;
        }
    }
    refresh_changed_files_now(&state, session_id, &worktree);
    StatusCode::OK.into_response()
}

// push and pull apply the engine's wire command rather than running raw git, keeping
// the in-flight dedup, leading-branch resolution and busy/done status.

async fn push(
    State(state): State<AppState>,
    ApiPath(id): ApiPath<String>,
    DuxQuery(operation): DuxQuery<OperationQuery>,
    headers: HeaderMap,
) -> Response {
    branch_action(
        &state,
        &headers,
        &operation,
        id,
        |session_id| WireCommand::Push { session_id },
        OperationKind::AgentPush,
    )
    .await
}

async fn pull(
    State(state): State<AppState>,
    ApiPath(id): ApiPath<String>,
    DuxQuery(operation): DuxQuery<OperationQuery>,
    headers: HeaderMap,
) -> Response {
    branch_action(
        &state,
        &headers,
        &operation,
        id,
        |session_id| WireCommand::Pull { session_id },
        OperationKind::AgentPull,
    )
    .await
}

/// A push or pull of agent `id`'s branch under a record of `kind` that ends
/// with the push's or pull's own final: `202` with the record while it runs,
/// `200` when it ended succeeded at dispatch, `409` when something holds the
/// branch, naming in `x-dux-operation` the record of a pull already running
/// under one, and a refusal by its reason (a standalone agent has no branch).
async fn branch_action(
    state: &AppState,
    headers: &HeaderMap,
    operation: &OperationQuery,
    id: String,
    command: impl FnOnce(String) -> WireCommand,
    kind: OperationKind,
) -> Response {
    if !id_within_bound(&id) {
        return unknown_session();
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
    crate::rest_common::recorded_answer(state, dispatched, operation, |_| {
        StatusCode::OK.into_response()
    })
}

/// The refusal when every file the browser named has left its section, naming the
/// first as a chip so the user can see which list went stale.
fn no_selected_files_left_prose(refused: usize, section: Section, first: &str) -> Prose {
    let word = section.word();
    if refused == 1 {
        Prose::new()
            .text("The selected file ")
            .name(first)
            .text(format!(
                " is not in this worktree's {word} changes any more. Refresh the changes and try \
                 again."
            ))
    } else {
        Prose::new()
            .text(format!(
                "None of the {refused} selected files are in this worktree's {word} changes any \
                 more, starting with "
            ))
            .name(first)
            .text(". Refresh the changes and try again.")
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use axum::http::Request;
    use tower::ServiceExt;

    use crate::test_support::router_no_auth;

    fn json_req(method: &str, uri: &str, body: &str) -> Request<axum::body::Body> {
        Request::builder()
            .method(method)
            .uri(uri)
            .header("content-type", "application/json")
            .body(axum::body::Body::from(body.to_string()))
            .unwrap()
    }

    /// A router whose session `s1` points at a real git repo, plus a clone of the
    /// live [`AppState`]. The state is captured through a probe route (the
    /// `extra_gated` hook `build_app` exposes for exactly this), which is the only
    /// way to reach the changes cache and the engine handle a real request sees.
    async fn router_with_session_and_state()
    -> (dux_core::test_scratch::ScratchDir, Router, AppState) {
        let tmp = dux_core::test_scratch::ScratchDir::new();
        let root = tmp.path().to_path_buf();
        let (app, state) = router_at(&tmp, root).await;
        (tmp, app, state)
    }

    /// [`router_with_session_and_state`] with every path reached through a
    /// symlink, the way macOS reaches a temp directory through `/var`, so git
    /// can print a worktree's resolved path where dux knows the given one.
    async fn router_through_a_symlink() -> (dux_core::test_scratch::ScratchDir, Router, AppState) {
        let tmp = dux_core::test_scratch::ScratchDir::new();
        let real = tmp.path().join("real");
        std::fs::create_dir_all(&real).unwrap();
        let link = tmp.path().join("link");
        std::os::unix::fs::symlink(&real, &link).unwrap();
        let (app, state) = router_at(&tmp, link).await;
        (tmp, app, state)
    }

    async fn router_at(
        tmp: &dux_core::test_scratch::ScratchDir,
        root: PathBuf,
    ) -> (Router, AppState) {
        router_at_through(tmp, root, |handle| handle).await
    }

    /// [`router_at`] with the engine handle passed through `wrap` first.
    async fn router_at_through(
        tmp: &dux_core::test_scratch::ScratchDir,
        root: PathBuf,
        wrap: impl FnOnce(crate::engine_actor::EngineHandle) -> crate::engine_actor::EngineHandle,
    ) -> (Router, AppState) {
        // The git repo lives in its own subdir so the dux runtime files at `root`
        // never show up as untracked changes.
        let wt = root.join("wt");
        std::fs::create_dir_all(&wt).unwrap();
        run_git(&wt, &["init", "-q", "-b", "main"]);
        run_git(&wt, &["config", "user.email", "t@example.com"]);
        run_git(&wt, &["config", "user.name", "t"]);
        std::fs::write(wt.join("f.txt"), "line1\n").unwrap();
        run_git(&wt, &["add", "f.txt"]);
        run_git(&wt, &["commit", "-q", "-m", "init"]);

        let paths = crate::test_support::test_paths(&root);
        std::fs::create_dir_all(&paths.worktrees_root).unwrap();
        {
            let store = dux_core::storage::SessionStore::open(&paths.sessions_db_path).unwrap();
            store
                .upsert_project(&dux_core::config::ProjectConfig {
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
            // A standalone agent in a plain directory: no repository, so every
            // mutating route must be refused by the workspace chokepoint.
            let plain = root.join("plain");
            std::fs::create_dir_all(&plain).unwrap();
            store
                .create_session(&standalone_session("sa1", plain.to_string_lossy().as_ref()))
                .unwrap();
            // A standalone agent whose folder sits INSIDE another repository,
            // which git would happily answer for from the parent.
            let parent = root.join("parent");
            std::fs::create_dir_all(parent.join("inside/node_modules")).unwrap();
            run_git(&parent, &["init", "-q", "-b", "main"]);
            std::fs::write(parent.join("inside/node_modules/a.js"), "a\n").unwrap();
            store
                .create_session(&standalone_session(
                    "sa2",
                    parent.join("inside").to_string_lossy().as_ref(),
                ))
                .unwrap();
            // A standalone agent whose folder a test deletes.
            let doomed = root.join("doomed");
            std::fs::create_dir_all(&doomed).unwrap();
            store
                .create_session(&standalone_session(
                    "sa3",
                    doomed.to_string_lossy().as_ref(),
                ))
                .unwrap();
        }
        let engine = crate::test_support::bootstrap_test_engine(&paths).unwrap();
        let handle = crate::test_support::spawn_test_engine(engine, tmp);
        let handle = wrap(handle);

        let slot: std::sync::Arc<std::sync::Mutex<Option<AppState>>> = std::sync::Arc::default();
        let captured = std::sync::Arc::clone(&slot);
        let probe = Router::new().route(
            "/test/state",
            axum::routing::get(move |State(state): State<AppState>| {
                let captured = std::sync::Arc::clone(&captured);
                async move {
                    *captured.lock().unwrap() = Some(state);
                    "ok"
                }
            }),
        );
        let app =
            crate::server::build_app(handle, probe, crate::server::RouterParams::plain_http());
        let resp = app
            .clone()
            .oneshot(
                Request::builder()
                    .method("GET")
                    .uri("/test/state")
                    .body(axum::body::Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(resp.status(), StatusCode::OK);
        let state = slot.lock().unwrap().take().expect("probe captured state");
        (app, state)
    }

    fn run_git(cwd: &Path, args: &[&str]) {
        let out = dux_core::test_git::fixture_git()
            .args(args)
            .current_dir(cwd)
            .output()
            .expect("spawn git");
        assert!(
            out.status.success(),
            "git {args:?} failed: {}",
            String::from_utf8_lossy(&out.stderr)
        );
    }

    fn sample_session(id: &str, worktree: &str) -> dux_core::model::AgentSession {
        let now = chrono::Utc::now();
        dux_core::model::AgentSession {
            id: id.to_string(),
            slot_tab_id: format!("{id}-slot"),
            provider: dux_core::model::ProviderKind::new("claude"),
            title: None,
            started_providers: Vec::new(),
            desired_running: true,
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
                    worktree_path: worktree.to_string(),
                },
            ),
        }
    }

    fn standalone_session(id: &str, folder: &str) -> dux_core::model::AgentSession {
        let mut session = sample_session(id, folder);
        session.workspace = dux_core::model::AgentWorkspace::Folder(
            dux_core::model::FolderWorkspace::chosen(folder.to_string()),
        );
        session
    }

    /// The refresh route has to do BOTH halves of what every mutating handler
    /// above does after it touches a file: ask the engine to recompute its own
    /// lists, and mark the REST cache entry stale so the next GET recomputes instead
    /// of re-serving the answer from before the user edited anything in a terminal.
    /// Doing only one of them looks like it worked and changes nothing.
    #[tokio::test]
    async fn refresh_changes_invalidates_the_cache_and_asks_the_engine_to_refresh() {
        let (_tmp, app, state) = router_with_session_and_state().await;

        // Prime the cache so there is a stale entry to drop.
        let resp = app
            .clone()
            .oneshot(
                Request::builder()
                    .method("GET")
                    .uri("/api/v1/sessions/s1/changes")
                    .body(axum::body::Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(resp.status(), StatusCode::OK);
        let generation_before = state.changes.invalidation_generation("s1");
        assert!(
            state.engine.refresh_requests().is_empty(),
            "nothing has asked the engine to refresh yet"
        );

        let resp = app
            .clone()
            .oneshot(json_req(
                "POST",
                "/api/v1/sessions/s1/git/refresh-changes",
                "{}",
            ))
            .await
            .unwrap();
        assert_eq!(resp.status(), StatusCode::OK);

        assert!(
            state.changes.invalidation_generation("s1") > generation_before,
            "the REST changed-files cache must be invalidated, or the next GET \
             serves the same stale answer"
        );
        let refreshes = state.engine.refresh_requests();
        assert_eq!(
            refreshes.len(),
            1,
            "the engine must be asked to recompute exactly once, got {refreshes:?}"
        );
        assert!(
            refreshes[0].ends_with("wt"),
            "the refresh must name the session's own worktree, got {:?}",
            refreshes[0]
        );
    }

    /// Same unknown-session behaviour as its neighbours in this module: a 404 from
    /// the shared worktree resolver.
    #[tokio::test]
    async fn refresh_changes_unknown_session_is_404() {
        let (_tmp, app) = router_no_auth();
        let resp = app
            .oneshot(json_req(
                "POST",
                "/api/v1/sessions/does-not-exist/git/refresh-changes",
                "{}",
            ))
            .await
            .unwrap();
        assert_eq!(resp.status(), StatusCode::NOT_FOUND);
    }

    /// A push and a pull answer `202` with a record of their own kind, followed
    /// or not, and the record ends with the push's or the pull's own final: here
    /// a failure, since the repository has no remote. A standalone agent has no
    /// branch to push or pull, so both are refused.
    #[tokio::test]
    async fn push_and_pull_answer_a_record_that_ends_with_their_own_final() {
        let (_tmp, app, _state) = router_with_session_and_state().await;
        for (verb, kind, failed) in [
            ("push", "agent.push", "Push to remote failed"),
            ("pull", "agent.pull", "Pull from remote failed"),
        ] {
            for query in ["", "?operation=1"] {
                let uri = format!("/api/v1/sessions/s1/git/{verb}{query}");
                let resp = app
                    .clone()
                    .oneshot(json_req("POST", &uri, ""))
                    .await
                    .unwrap();
                let status = resp.status();
                let operation = resp
                    .headers()
                    .get(dux_core::client::stated::OPERATION_HEADER)
                    .map(|value| value.to_str().unwrap().to_string());
                let text = body_text(resp).await;
                assert_eq!(status, StatusCode::ACCEPTED, "{uri}: {text}");
                let record: serde_json::Value = serde_json::from_str(&text).unwrap();
                assert_eq!(record["kind"], kind, "{uri}: {record}");
                let id = record["id"].as_str().unwrap().to_string();
                assert_eq!(operation.as_deref(), Some(id.as_str()), "{uri}");

                let resp = app
                    .clone()
                    .oneshot(json_req(
                        "GET",
                        &format!("/api/v1/operations/{id}?wait_seconds=20"),
                        "",
                    ))
                    .await
                    .unwrap();
                let record: serde_json::Value =
                    serde_json::from_str(&body_text(resp).await).unwrap();
                assert_eq!(record["state"], "failed", "{uri}: {record}");
                assert!(
                    record["message"]
                        .as_str()
                        .is_some_and(|message| message.starts_with(failed)),
                    "{uri}: {record}"
                );
            }
            let uri = format!("/api/v1/sessions/sa1/git/{verb}");
            let resp = app
                .clone()
                .oneshot(json_req("POST", &uri, ""))
                .await
                .unwrap();
            assert_eq!(resp.status(), StatusCode::UNPROCESSABLE_ENTITY, "{uri}");
            assert_eq!(
                resp.headers()[dux_core::answer::REASON_HEADER],
                "refused",
                "{uri}"
            );
        }
    }

    /// A push origin refuses with a long reason: the toast's sentence is cut,
    /// and the record the command line reads keeps every word of it.
    #[tokio::test]
    async fn a_long_push_refusal_is_cut_in_the_status_and_whole_in_the_record() {
        let (tmp, app, state) = router_with_session_and_state().await;
        let origin = tmp.path().join("origin.git");
        run_git(tmp.path(), &["init", "-q", "--bare", "origin.git"]);
        let reason = "r".repeat(dux_core::command_output::STATUS_OUTPUT_CHARS * 2);
        let hook = origin.join("hooks/pre-receive");
        std::fs::create_dir_all(hook.parent().unwrap()).unwrap();
        std::fs::write(
            &hook,
            format!("#!/bin/sh\necho 'policy refused: {reason}' >&2\nexit 1\n"),
        )
        .unwrap();
        std::fs::set_permissions(&hook, std::os::unix::fs::PermissionsExt::from_mode(0o755))
            .unwrap();
        run_git(
            &tmp.path().join("wt"),
            &["remote", "add", "origin", origin.to_str().unwrap()],
        );

        let resp = app
            .clone()
            .oneshot(json_req(
                "POST",
                "/api/v1/sessions/s1/git/push?operation=1",
                "",
            ))
            .await
            .unwrap();
        let record: serde_json::Value = serde_json::from_str(&body_text(resp).await).unwrap();
        let id = record["id"].as_str().unwrap().to_string();
        let resp = app
            .clone()
            .oneshot(json_req(
                "GET",
                &format!("/api/v1/operations/{id}?wait_seconds=20"),
                "",
            ))
            .await
            .unwrap();
        let record: serde_json::Value = serde_json::from_str(&body_text(resp).await).unwrap();

        assert_eq!(record["state"], "failed", "{record}");
        let kept = record["message"].as_str().unwrap();
        assert!(kept.contains(&reason), "the record was cut: {kept}");
        assert!(!kept.contains("dux.log"), "{kept}");
        let shown = state
            .engine
            .status_snapshot()
            .into_iter()
            .find(|status| status.key.as_deref() == Some(id.as_str()))
            .expect("the push's final is showing")
            .message;
        assert!(shown.starts_with("Push to remote failed: "), "{shown}");
        assert!(!shown.contains(&reason), "the status was not cut: {shown}");
        assert!(shown.contains("the full output is in dux.log"), "{shown}");
    }

    /// An over-long id is refused before any lookup, exactly like stage/unstage.
    #[tokio::test]
    async fn refresh_changes_over_long_id_is_404() {
        let (_tmp, app) = router_no_auth();
        let id = "a".repeat(crate::rest_common::MAX_ID_LEN + 1);
        let resp = app
            .oneshot(json_req(
                "POST",
                &format!("/api/v1/sessions/{id}/git/refresh-changes"),
                "{}",
            ))
            .await
            .unwrap();
        assert_eq!(resp.status(), StatusCode::NOT_FOUND);
    }

    #[tokio::test]
    async fn commit_rejects_over_length_message_with_400() {
        let (_tmp, app) = router_no_auth();
        // Build a message one character over the cap using 'a' (1-byte ASCII
        // so chars().count() == len(), making the boundary explicit).
        let long_msg = "a".repeat(MAX_COMMIT_MSG_LEN + 1);
        let body = format!(r#"{{"message":"{long_msg}"}}"#);
        let resp = app
            .oneshot(json_req(
                "POST",
                "/api/v1/sessions/abc123/git/commit",
                &body,
            ))
            .await
            .unwrap();
        assert_eq!(resp.status(), StatusCode::BAD_REQUEST);
    }

    #[tokio::test]
    async fn commit_accepts_message_at_exactly_the_length_cap() {
        let (_tmp, app) = router_no_auth();
        let ok_msg = "a".repeat(MAX_COMMIT_MSG_LEN);
        let body = format!(r#"{{"message":"{ok_msg}"}}"#);
        let resp = app
            .oneshot(json_req(
                "POST",
                "/api/v1/sessions/abc123/git/commit",
                &body,
            ))
            .await
            .unwrap();
        // The at-cap message passes the length gate; the session does not exist,
        // so the handler returns 404 from the worktree lookup rather than 400.
        assert_eq!(
            resp.status(),
            StatusCode::NOT_FOUND,
            "at-cap message must pass the length gate and reach the session lookup (404)"
        );
    }

    /// A commit message of exactly `MAX_COMMIT_MSG_LEN` MULTI-BYTE characters must
    /// not be rejected with 400. Proves the cap uses `.chars().count()` rather than
    /// `.len()` (a 2-byte char like 'e with acute' has byte length > char count).
    #[tokio::test]
    async fn commit_accepts_multibyte_message_at_exactly_the_length_cap() {
        let (_tmp, app) = router_no_auth();
        // 'é' is 2 UTF-8 bytes; MAX_COMMIT_MSG_LEN copies = MAX_COMMIT_MSG_LEN
        // chars but 2*MAX_COMMIT_MSG_LEN bytes. A byte-based cap would reject this.
        let ok_msg = "é".repeat(MAX_COMMIT_MSG_LEN);
        let body = format!(r#"{{"message":"{ok_msg}"}}"#);
        let resp = app
            .oneshot(json_req(
                "POST",
                "/api/v1/sessions/abc123/git/commit",
                &body,
            ))
            .await
            .unwrap();
        assert_eq!(
            resp.status(),
            StatusCode::NOT_FOUND,
            "multi-byte at-cap message must pass the length gate (cap is chars, not bytes)"
        );
    }

    /// The discard route classifies the file itself, BEFORE `run_git`, so its
    /// error arm carries its own redaction rather than inheriting one. Removing
    /// that call left the whole `dux-web` suite green, which is why this test
    /// exists.
    ///
    /// The failure is built by [`break_the_index`]: git still confirms the
    /// folder is a repository's top level, then `git status` names the index
    /// by absolute path on stderr, and `changed_files` passes that text
    /// through, so the server's layout would reach a browser that may be on
    /// another machine entirely.
    ///
    /// The directory itself stays: a worktree that is gone is its own verdict,
    /// refused with 422 refused before classify runs, and the engine's background
    /// pollers reach that verdict on their own schedule, so deleting it made
    /// the status this test reads depend on which got there first.
    #[tokio::test]
    async fn discard_strips_the_server_path_from_a_classify_refusal() {
        let (tmp, app, _state) = router_with_session_and_state().await;
        let worktree = tmp.path().join("wt");
        break_the_index(&worktree);

        let resp = app
            .oneshot(json_req(
                "POST",
                "/api/v1/sessions/s1/git/discard",
                r#"{"path":"f.txt"}"#,
            ))
            .await
            .unwrap();

        assert_eq!(resp.status(), StatusCode::INTERNAL_SERVER_ERROR);
        assert_eq!(
            resp.headers()
                .get("x-dux-reason")
                .and_then(|v| v.to_str().ok()),
            Some("failed")
        );
        let body = String::from_utf8(
            axum::body::to_bytes(resp.into_body(), 64 * 1024)
                .await
                .unwrap()
                .to_vec(),
        )
        .unwrap();
        assert!(
            body.contains("git status failed"),
            "the reason must survive the redaction: {body}"
        );
        assert!(
            !body.contains(worktree.to_string_lossy().as_ref()),
            "the response must not carry the server's worktree path: {body}"
        );
    }

    /// Leaves `worktree` a repository's top level, as git confirms before any
    /// read, whose reads fail naming its path: its git directory moves to
    /// `.git-real`, which its `.git` file names relatively, so git resolves it
    /// from the worktree's real path, and its index becomes a folder git
    /// cannot read.
    fn break_the_index(worktree: &Path) {
        std::fs::rename(worktree.join(".git"), worktree.join(".git-real")).unwrap();
        std::fs::write(worktree.join(".git"), "gitdir: .git-real\n").unwrap();
        let index = worktree.join(".git-real").join("index");
        let _ = std::fs::remove_file(&index);
        std::fs::create_dir(&index).unwrap();
    }

    /// Sends `body` to `route` for a session whose path runs through a
    /// symlink and whose reads fail as [`break_the_index`] leaves them. git
    /// names the index by the worktree's RESOLVED path, which the session does
    /// not record. Answers the status, the body, and both forms of the path.
    async fn through_a_symlink_with_a_broken_gitdir(
        route: &str,
        body: &str,
    ) -> (StatusCode, String, PathBuf, PathBuf) {
        let (tmp, app, _state) = router_through_a_symlink().await;
        let worktree = tmp.path().join("link").join("wt");
        let resolved = std::fs::canonicalize(&worktree).unwrap();
        assert_ne!(worktree, resolved);
        break_the_index(&worktree);

        let resp = app.oneshot(json_req("POST", route, body)).await.unwrap();
        let status = resp.status();
        let body = String::from_utf8(
            axum::body::to_bytes(resp.into_body(), 64 * 1024)
                .await
                .unwrap()
                .to_vec(),
        )
        .unwrap();
        (status, body, worktree, resolved)
    }

    fn assert_names_neither_form(body: &str, worktree: &Path, resolved: &Path) {
        assert!(
            // git names either the gitdir it could not find or the `.git` file
            // pointing at it, depending on its version; both sit in the worktree.
            body.contains("git status failed") && body.contains(" ./"),
            "the reason must survive the redaction: {body}"
        );
        assert!(
            !body.contains(resolved.to_string_lossy().as_ref())
                && !body.contains(worktree.to_string_lossy().as_ref()),
            "the response must not carry the server's worktree path: {body}"
        );
    }

    #[tokio::test]
    async fn discard_strips_the_resolved_server_path_from_a_classify_refusal() {
        let (status, body, worktree, resolved) = through_a_symlink_with_a_broken_gitdir(
            "/api/v1/sessions/s1/git/discard",
            r#"{"path":"f.txt"}"#,
        )
        .await;
        assert_eq!(status, StatusCode::INTERNAL_SERVER_ERROR);
        assert_names_neither_form(&body, &worktree, &resolved);
    }

    #[tokio::test]
    async fn stage_files_strips_the_resolved_server_path_from_a_failed_read() {
        let (status, body, worktree, resolved) = through_a_symlink_with_a_broken_gitdir(
            "/api/v1/sessions/s1/git/stage-files",
            r#"{"paths":["f.txt"]}"#,
        )
        .await;
        assert_eq!(status, StatusCode::INTERNAL_SERVER_ERROR);
        assert_names_neither_form(&body, &worktree, &resolved);
    }

    /// A failing git helper must tell the browser WHY. The action alone plus a
    /// pointer to `dux.log` is not actionable, and on a remote browser that log
    /// is on a machine the reader may not be able to reach. The server's
    /// worktree path is still stripped, because the browser has no use for it.
    #[tokio::test]
    async fn run_git_reports_gits_reason_with_the_action_and_without_the_server_path() {
        let worktree = PathBuf::from("/home/someone/.config/dux/worktrees/proj/agent");
        let stderr = "error: 'trailing-whitespace' hook failed; \
                      see /home/someone/.config/dux/worktrees/proj/agent/out.log";
        let hold = dux_core::worktree_ops::WorktreeOps::new()
            .hold(&worktree, dux_core::worktree_ops::WorktreeOpKind::Commit)
            .unwrap();
        let turn = super::lane_turn(&worktree).await.expect("a turn");
        let err = super::run_git(
            "commit the staged changes",
            &worktree,
            hold,
            turn,
            move || Err::<(), _>(anyhow::anyhow!("git commit failed: {stderr}")),
        )
        .await
        .expect_err("a failing git op must produce a response")
        .into_response();

        assert_eq!(err.status(), StatusCode::INTERNAL_SERVER_ERROR);
        let body = String::from_utf8(
            axum::body::to_bytes(err.into_body(), 64 * 1024)
                .await
                .unwrap()
                .to_vec(),
        )
        .unwrap();
        assert!(
            body.contains("commit the staged changes"),
            "the response must still name what failed: {body}"
        );
        assert!(
            body.contains("'trailing-whitespace' hook failed"),
            "the response must carry git's reason: {body}"
        );
        assert!(
            !body.contains("/home/someone"),
            "the response must not carry a server path: {body}"
        );
        assert!(
            body.contains("./out.log"),
            "the path should be relative to the worktree, not dropped: {body}"
        );
    }

    async fn body_text(resp: Response) -> String {
        String::from_utf8(
            axum::body::to_bytes(resp.into_body(), 1024 * 1024)
                .await
                .unwrap()
                .to_vec(),
        )
        .unwrap()
    }

    /// Dirty three working-tree files in the fixture worktree, one of them named
    /// so git would read it as an option.
    fn dirty_three(worktree: &Path) {
        std::fs::write(worktree.join("f.txt"), "line1\nline2\n").unwrap();
        std::fs::write(worktree.join("second.txt"), "new\n").unwrap();
        std::fs::write(worktree.join("-lead.txt"), "new\n").unwrap();
    }

    /// Send `uri` with `body` as its own request and give it time to take its
    /// place in the worktree's lane.
    async fn queued(
        app: &axum::Router,
        uri: &'static str,
        body: &'static str,
    ) -> tokio::task::JoinHandle<Result<axum::response::Response, std::convert::Infallible>> {
        let request = tokio::spawn(app.clone().oneshot(json_req("POST", uri, body)));
        tokio::time::sleep(std::time::Duration::from_millis(150)).await;
        request
    }

    /// A discard the server stopped waiting for on a dead drive still holds the
    /// worktree and its turn in the worktree's lane until git has ended. Git
    /// hangs in a smudge filter that waits on a pipe until the test writes to it.
    #[tokio::test]
    async fn a_given_up_discard_holds_the_worktree_until_git_ends() {
        let (tmp, app, state) = router_with_session_and_state().await;
        let worktree = tmp.path().join("wt");
        let pipe = tmp.path().join("pipe");
        let started = tmp.path().join("started");
        let made = std::process::Command::new("mkfifo")
            .arg(&pipe)
            .status()
            .expect("mkfifo");
        assert!(made.success());
        let release = OpensOnDrop(pipe.clone());
        let smudge = format!(
            "touch '{}'; cat '{}' >/dev/null; cat",
            started.display(),
            pipe.display()
        );
        run_git(&worktree, &["config", "filter.hang.clean", "cat"]);
        run_git(&worktree, &["config", "filter.hang.smudge", &smudge]);
        std::fs::create_dir_all(worktree.join(".git/info")).unwrap();
        std::fs::write(worktree.join(".git/info/attributes"), "f.txt filter=hang\n").unwrap();
        std::fs::write(worktree.join("f.txt"), "edited\n").unwrap();

        let discard = tokio::spawn(app.clone().oneshot(json_req(
            "POST",
            "/api/v1/sessions/s1/git/discard",
            r#"{"path":"f.txt","kind":"file"}"#,
        )));
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(15);
        while !started.exists() {
            assert!(std::time::Instant::now() < deadline, "git never ran");
            tokio::time::sleep(std::time::Duration::from_millis(20)).await;
        }
        let dead = dux_core::folder_wait::silence(&worktree);
        while !discard.is_finished() {
            assert!(
                std::time::Instant::now() < deadline,
                "the discard stayed busy"
            );
            dead.pass_the_wait();
            tokio::time::sleep(std::time::Duration::from_millis(50)).await;
        }
        drop(dead);
        let answered = discard.await.unwrap().unwrap();
        let reason = hdr(answered.headers(), "x-dux-reason").map(str::to_string);
        assert_eq!(
            reason.as_deref(),
            Some("no-answer"),
            "{}",
            body_text(answered).await
        );
        assert!(
            !state.engine.worktree_ops().holders(&worktree).is_empty(),
            "the worktree was let go while git still ran"
        );
        assert!(
            dux_core::changes_lane::try_turn(&worktree).is_none(),
            "the next change could start while git still ran"
        );

        drop(release);
        while !state.engine.worktree_ops().holders(&worktree).is_empty() {
            assert!(
                std::time::Instant::now() < deadline,
                "the worktree stayed held after git ended"
            );
            tokio::time::sleep(std::time::Duration::from_millis(50)).await;
        }
        assert!(dux_core::changes_lane::try_turn(&worktree).is_some());
    }

    /// A pipe a hung reader waits on, opened and closed when this drops so the
    /// reader reads its end.
    struct OpensOnDrop(PathBuf);

    impl Drop for OpensOnDrop {
        fn drop(&mut self) {
            // Opened for both, a pipe opens at once whether a reader waits or not;
            // held until the reader has opened it, closing it ends the read.
            let opened = std::fs::OpenOptions::new()
                .read(true)
                .write(true)
                .open(&self.0);
            std::thread::sleep(std::time::Duration::from_millis(200));
            drop(opened);
        }
    }

    /// A commit asked for after a stage sees the stage: its nothing-staged
    /// check runs in its own turn, after the stage's, not as it arrives.
    #[tokio::test]
    async fn a_commit_after_a_stage_sees_what_the_stage_staged() {
        let (tmp, app, _state) = router_with_session_and_state().await;
        let worktree = tmp.path().join("wt");
        dirty_three(&worktree);
        let running = dux_core::changes_lane::ticket(&worktree).wait();

        let stage = queued(&app, "/api/v1/sessions/s1/git/stage", r#"{"path":"f.txt"}"#).await;
        let commit = queued(
            &app,
            "/api/v1/sessions/s1/git/commit",
            r#"{"message":"after the stage"}"#,
        )
        .await;
        drop(running);

        let staged = stage.await.unwrap().unwrap();
        assert_eq!(staged.status(), StatusCode::OK);
        let committed = commit.await.unwrap().unwrap();
        assert_eq!(
            committed.status(),
            StatusCode::OK,
            "{}",
            body_text(committed).await
        );
    }

    /// A commit asked for while the changes listing is reading waits for that
    /// read's turn, rather than meet an index lock held beside it and fail.
    /// This was the commit-after-a-stage flake: the stage's refresh read the
    /// listing beside the commit.
    /// The read's first `git status` runs an fsmonitor hook that takes the lock
    /// itself, as another git program would, and holds it until the test lets go.
    #[tokio::test]
    async fn a_commit_waits_for_a_changes_listing_that_is_reading() {
        let (tmp, app, state) = router_with_session_and_state().await;
        let worktree = tmp.path().join("wt");
        std::fs::write(worktree.join("f.txt"), "line1\nline2\n").unwrap();
        run_git(&worktree, &["add", "f.txt"]);
        let git_dir = worktree.join(".git");
        let hook = git_dir.join("fsmonitor-hold");
        std::fs::write(
            &hook,
            "#!/bin/sh\n\
             mkdir .git/held 2>/dev/null || exit 1\n\
             touch .git/index.lock\n\
             while [ ! -e .git/release ]; do sleep 0.02; done\n\
             rm -f .git/index.lock\n\
             exit 1\n",
        )
        .unwrap();
        std::fs::set_permissions(&hook, std::os::unix::fs::PermissionsExt::from_mode(0o755))
            .unwrap();
        run_git(
            &worktree,
            &["config", "core.fsmonitor", hook.to_str().unwrap()],
        );

        state.changes.invalidate("s1".to_string());
        while !git_dir.join("held").exists() {
            tokio::time::sleep(std::time::Duration::from_millis(10)).await;
        }
        let commit = tokio::spawn(app.clone().oneshot(json_req(
            "POST",
            "/api/v1/sessions/s1/git/commit",
            r#"{"message":"while the list reads"}"#,
        )));
        // Longer than a change waits for an outside program's lock, so a commit
        // outside the lane would have run git, met the lock and answered.
        tokio::time::sleep(std::time::Duration::from_millis(1500)).await;
        assert!(
            !commit.is_finished(),
            "the commit ran beside the listing's git status"
        );

        std::fs::write(git_dir.join("release"), "").unwrap();
        let committed = commit.await.unwrap().unwrap();
        assert_eq!(
            committed.status(),
            StatusCode::OK,
            "{}",
            body_text(committed).await
        );
    }

    /// A discard whose occupancy check the engine takes and never answers is
    /// the 503 for no answer, and deletes nothing.
    #[tokio::test]
    async fn a_discard_the_engine_never_checks_is_no_answer_and_deletes_nothing() {
        use crate::engine_actor::{EngineRequest, Pass, passing_through};
        let tmp = dux_core::test_scratch::ScratchDir::new();
        let (app, _state) = router_at_through(&tmp, tmp.path().to_path_buf(), |handle| {
            passing_through(handle, |request| match request {
                EngineRequest::DestructiveCheck(..) => Pass::Drop,
                _ => Pass::Forward,
            })
        })
        .await;
        let worktree = tmp.path().join("wt");
        dirty_three(&worktree);

        let resp = app
            .oneshot(json_req(
                "POST",
                "/api/v1/sessions/s1/git/discard",
                r#"{"path":"second.txt","kind":"file"}"#,
            ))
            .await
            .unwrap();

        assert_eq!(resp.status(), StatusCode::SERVICE_UNAVAILABLE);
        assert_eq!(
            resp.headers()
                .get(dux_core::answer::REASON_HEADER)
                .and_then(|value| value.to_str().ok()),
            Some("no-answer")
        );
        assert!(worktree.join("second.txt").exists());
    }

    /// A discard asked for after a stage of the same new file reads the file
    /// as the stage left it: staged, so it is refused, and the file stays.
    #[tokio::test]
    async fn a_discard_after_a_stage_does_not_delete_the_staged_file() {
        let (tmp, app, _state) = router_with_session_and_state().await;
        let worktree = tmp.path().join("wt");
        dirty_three(&worktree);
        let running = dux_core::changes_lane::ticket(&worktree).wait();

        let stage = queued(
            &app,
            "/api/v1/sessions/s1/git/stage",
            r#"{"path":"second.txt"}"#,
        )
        .await;
        let discard = queued(
            &app,
            "/api/v1/sessions/s1/git/discard",
            r#"{"path":"second.txt","kind":"file"}"#,
        )
        .await;
        drop(running);

        assert_eq!(stage.await.unwrap().unwrap().status(), StatusCode::OK);
        let discarded = discard.await.unwrap().unwrap();
        assert_eq!(discarded.status(), StatusCode::UNPROCESSABLE_ENTITY);
        assert_eq!(
            discarded
                .headers()
                .get("x-dux-reason")
                .and_then(|v| v.to_str().ok()),
            Some("refused")
        );
        assert!(
            worktree.join("second.txt").exists(),
            "the staged file was deleted"
        );
    }

    /// A working copy whose repository went away while a checkout around it
    /// remains: git asked there would answer for that checkout. The engine has
    /// not looked again, so its verdict still says the working copy is there;
    /// the routes ask git in the same work, refuse, and touch nothing.
    #[tokio::test]
    async fn web_changes_refuse_a_working_copy_that_became_a_folder_inside_another_checkout() {
        let (tmp, app, _state) = router_with_session_and_state().await;
        let worktree = tmp.path().join("wt");
        std::fs::remove_dir_all(worktree.join(".git")).unwrap();
        run_git(tmp.path(), &["init", "-q", "-b", "main"]);
        run_git(tmp.path(), &["config", "user.email", "t@example.com"]);
        run_git(tmp.path(), &["config", "user.name", "t"]);
        std::fs::write(tmp.path().join("staged.txt"), "staged\n").unwrap();
        run_git(tmp.path(), &["add", "staged.txt"]);
        std::fs::write(tmp.path().join("loose.txt"), "loose\n").unwrap();
        let index = || {
            let out = dux_core::test_git::fixture_git()
                .args(["ls-files", "--stage"])
                .current_dir(tmp.path())
                .output()
                .unwrap();
            String::from_utf8_lossy(&out.stdout).into_owned()
        };
        let before = index();

        for (route, body) in [
            ("stage", r#"{"path":"loose.txt"}"#),
            ("stage-files", r#"{"paths":["loose.txt"]}"#),
            ("commit", r#"{"message":"into the checkout around it"}"#),
        ] {
            let resp = app
                .clone()
                .oneshot(json_req(
                    "POST",
                    &format!("/api/v1/sessions/s1/git/{route}"),
                    body,
                ))
                .await
                .unwrap();
            let status = resp.status();
            let text = body_text(resp).await;
            assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY, "{route}: {text}");
            assert!(text.contains("no longer a git worktree"), "{route}: {text}");
            assert_eq!(index(), before, "{route}");
        }
        let out = dux_core::test_git::fixture_git()
            .args(["rev-parse", "--verify", "--quiet", "HEAD"])
            .current_dir(tmp.path())
            .output()
            .unwrap();
        assert!(
            !out.status.success(),
            "a commit landed in the checkout around it"
        );
    }

    /// The changes listing of a working copy that became a folder inside
    /// another checkout is refused as the other reads are: 422 with the
    /// folder's sentence, never git's listing of the checkout around it.
    #[tokio::test]
    async fn the_changes_listing_refuses_a_working_copy_that_became_a_folder_inside_another_checkout()
     {
        let (tmp, app, _state) = router_with_session_and_state().await;
        let worktree = tmp.path().join("wt");
        std::fs::remove_dir_all(worktree.join(".git")).unwrap();
        run_git(tmp.path(), &["init", "-q", "-b", "main"]);
        std::fs::write(tmp.path().join("loose.txt"), "loose\n").unwrap();

        let resp = app
            .clone()
            .oneshot(get_req("/api/v1/sessions/s1/changes"))
            .await
            .unwrap();
        let status = resp.status();
        let text = body_text(resp).await;
        assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY, "{text}");
        assert!(text.contains("no longer a git worktree"), "{text}");
    }

    /// A stage from the browser waits its turn behind a change to the same
    /// worktree still running from anywhere (the engine, the terminal UI), so
    /// two changes asked one after the other never land the other way round.
    #[tokio::test]
    async fn a_web_stage_waits_for_an_earlier_change_to_its_worktree() {
        let (tmp, app, _state) = router_with_session_and_state().await;
        let worktree = tmp.path().join("wt");
        dirty_three(&worktree);
        let running = dux_core::changes_lane::ticket(&worktree).wait();

        let request = tokio::spawn(app.clone().oneshot(json_req(
            "POST",
            "/api/v1/sessions/s1/git/stage",
            r#"{"path":"second.txt"}"#,
        )));
        tokio::time::sleep(std::time::Duration::from_millis(300)).await;
        assert!(
            !request.is_finished(),
            "the stage ran past the earlier change"
        );

        drop(running);
        let resp = request.await.unwrap().unwrap();
        assert_eq!(resp.status(), StatusCode::OK, "{}", body_text(resp).await);
        let staged = tokio::task::spawn_blocking(move || {
            dux_core::git::changed_files_for_display(&worktree)
                .unwrap()
                .0
        })
        .await
        .unwrap();
        assert!(staged.iter().any(|file| file.path == "second.txt"));
    }

    /// The batch route does in ONE call what N single-path calls did: one git
    /// invocation, one changed-files refresh, one broadcast. A per-path loop
    /// would refresh N times and the pane would churn.
    #[tokio::test]
    async fn stage_files_stages_every_named_path_and_refreshes_once() {
        let (tmp, app, state) = router_with_session_and_state().await;
        let worktree = tmp.path().join("wt");
        dirty_three(&worktree);

        let resp = app
            .clone()
            .oneshot(json_req(
                "POST",
                "/api/v1/sessions/s1/git/stage-files",
                r#"{"paths":["f.txt","second.txt","-lead.txt"]}"#,
            ))
            .await
            .unwrap();
        assert_eq!(resp.status(), StatusCode::OK);
        let body = body_text(resp).await;
        assert!(
            body.contains("f.txt"),
            "the response lists what it did: {body}"
        );
        assert!(
            body.contains("-lead.txt"),
            "an option-looking path is a path, not a flag: {body}"
        );

        let staged = tokio::task::spawn_blocking(move || {
            let (staged, _) = dux_core::git::changed_files_for_display(&worktree).unwrap();
            let mut paths: Vec<String> = staged.into_iter().map(|f| f.path).collect();
            paths.sort();
            paths
        })
        .await
        .unwrap();
        assert_eq!(
            staged,
            vec![
                "-lead.txt".to_string(),
                "f.txt".to_string(),
                "second.txt".to_string()
            ],
        );
        assert_eq!(
            state.engine.refresh_requests().len(),
            1,
            "a batch must refresh the changed files exactly once",
        );
    }

    /// A folded folder is one path on the wire and the git routes act on the
    /// whole of it: stage it, unstage it, and discard it (which deletes it).
    /// A file inside it is a real change too, and the section validation lets
    /// it through once git lists it there: both surfaces name such paths by
    /// expanding a folder.
    #[tokio::test]
    async fn a_folded_folder_is_staged_unstaged_and_discarded_whole() {
        let (tmp, app, _state) = router_with_session_and_state().await;
        let worktree = tmp.path().join("wt");
        for index in 0..12 {
            let dir = worktree
                .join("node_modules")
                .join(format!("pkg{}", index / 4));
            std::fs::create_dir_all(&dir).unwrap();
            std::fs::write(dir.join(format!("f{index}.js")), "x\n").unwrap();
        }
        let lists = |worktree: PathBuf| async move {
            tokio::task::spawn_blocking(move || {
                dux_core::git::changed_files_for_display(&worktree).unwrap()
            })
            .await
            .unwrap()
        };
        // A folder row of `count` files, whatever its fingerprint.
        let folder =
            |file: &dux_core::model::ChangedFile| (file.is_expandable(), file.file_count());

        let resp = app
            .clone()
            .oneshot(json_req(
                "POST",
                "/api/v1/sessions/s1/git/stage",
                r#"{"path":"node_modules"}"#,
            ))
            .await
            .unwrap();
        assert_eq!(resp.status(), StatusCode::OK, "{}", body_text(resp).await);
        let (staged, unstaged) = lists(worktree.clone()).await;
        assert!(unstaged.is_empty(), "{unstaged:?}");
        assert_eq!(staged.len(), 1);
        assert_eq!(staged[0].path, "node_modules");
        assert_eq!(folder(&staged[0]), (true, 12));

        // One file inside the staged folder, named by its path as an expanded
        // row would name it.
        let resp = app
            .clone()
            .oneshot(json_req(
                "POST",
                "/api/v1/sessions/s1/git/unstage-files",
                r#"{"paths":["node_modules/pkg0/f0.js"]}"#,
            ))
            .await
            .unwrap();
        assert_eq!(resp.status(), StatusCode::OK, "{}", body_text(resp).await);
        // The folder is staged in part now, so it opens up, but only down the
        // path to the unstaged file: its sibling packages stay folded.
        let (staged, unstaged) = lists(worktree.clone()).await;
        let mut rows: Vec<(String, bool, usize)> = staged
            .iter()
            .map(|f| (f.path.clone(), f.is_folder(), f.file_count()))
            .collect();
        rows.sort();
        assert_eq!(
            rows,
            vec![
                ("node_modules/pkg0/f1.js".to_string(), false, 1),
                ("node_modules/pkg0/f2.js".to_string(), false, 1),
                ("node_modules/pkg0/f3.js".to_string(), false, 1),
                ("node_modules/pkg1".to_string(), true, 4),
                ("node_modules/pkg2".to_string(), true, 4),
            ]
        );
        assert!(unstaged.iter().any(|f| f.path == "node_modules/pkg0/f0.js"));

        // Staging that file again makes the folder whole, and one row again.
        let resp = app
            .clone()
            .oneshot(json_req(
                "POST",
                "/api/v1/sessions/s1/git/stage-files",
                r#"{"paths":["node_modules/pkg0/f0.js"]}"#,
            ))
            .await
            .unwrap();
        assert_eq!(resp.status(), StatusCode::OK, "{}", body_text(resp).await);
        let (staged, _) = lists(worktree.clone()).await;
        assert_eq!(staged.len(), 1);
        assert_eq!(folder(&staged[0]), (true, 12));

        let resp = app
            .clone()
            .oneshot(json_req(
                "POST",
                "/api/v1/sessions/s1/git/unstage",
                r#"{"path":"node_modules"}"#,
            ))
            .await
            .unwrap();
        assert_eq!(resp.status(), StatusCode::OK, "{}", body_text(resp).await);
        let (staged, unstaged) = lists(worktree.clone()).await;
        assert!(staged.is_empty(), "{staged:?}");
        assert_eq!(unstaged.len(), 1);
        assert_eq!(folder(&unstaged[0]), (true, 12));

        let resp = app
            .clone()
            .oneshot(json_req(
                "POST",
                "/api/v1/sessions/s1/git/discard",
                r#"{"path":"node_modules","kind":"directory","files":12}"#,
            ))
            .await
            .unwrap();
        assert_eq!(resp.status(), StatusCode::OK, "{}", body_text(resp).await);
        assert!(!worktree.join("node_modules").exists());
        let (staged, unstaged) = lists(worktree.clone()).await;
        assert!(staged.is_empty() && unstaged.is_empty());
    }

    /// A path that climbs out of a folded folder is not a file inside it. Each
    /// route refuses one before git or the filesystem sees it, and the worktree
    /// is exactly as it was: before this, `node_modules/..` as a discard emptied
    /// the worktree, `.git` included.
    #[tokio::test]
    async fn crafted_paths_through_a_folded_folder_are_refused_by_every_route() {
        let (tmp, app, _state) = router_with_session_and_state().await;
        let worktree = tmp.path().join("wt");
        std::fs::create_dir_all(worktree.join("node_modules/pkg")).unwrap();
        std::fs::write(worktree.join("node_modules/pkg/a.js"), "a\n").unwrap();
        let crafted = [
            "node_modules/..",
            "node_modules/../f.txt",
            "node_modules/./pkg/a.js",
            "node_modules//pkg/a.js",
            "node_modules/pkg/../../f.txt",
            "node_modules/../.git",
            "/node_modules/pkg/a.js",
        ];
        for path in crafted {
            let one = serde_json::json!({ "path": path }).to_string();
            let many = serde_json::json!({ "paths": [path] }).to_string();
            for (route, body) in [
                ("discard", &one),
                ("stage", &one),
                ("unstage", &one),
                ("stage-files", &many),
                ("unstage-files", &many),
            ] {
                let resp = app
                    .clone()
                    .oneshot(json_req(
                        "POST",
                        &format!("/api/v1/sessions/s1/git/{route}"),
                        body,
                    ))
                    .await
                    .unwrap();
                assert!(
                    resp.status().is_client_error() || resp.status().is_server_error(),
                    "{route} with {path:?} must be refused, got {}",
                    resp.status()
                );
            }
        }
        assert_eq!(
            std::fs::read_to_string(worktree.join("f.txt")).unwrap(),
            "line1\n"
        );
        assert!(worktree.join(".git/HEAD").exists());
        assert!(worktree.join("node_modules/pkg/a.js").exists());
        let (staged, unstaged) = tokio::task::spawn_blocking(move || {
            dux_core::git::changed_files_for_display(&worktree).unwrap()
        })
        .await
        .unwrap();
        assert!(staged.is_empty(), "{staged:?}");
        assert_eq!(unstaged.len(), 1, "{unstaged:?}");
    }

    /// The discard names what the user confirmed. A folder that became a
    /// repository before the request landed is refused, and a repository is
    /// deleted only when the request names it as one.
    #[tokio::test]
    async fn a_discard_is_refused_when_the_folder_changed_kind() {
        let (tmp, app, _state) = router_with_session_and_state().await;
        let worktree = tmp.path().join("wt");
        std::fs::create_dir_all(worktree.join("scratch")).unwrap();
        std::fs::write(worktree.join("scratch/a.js"), "a\n").unwrap();
        run_git(&worktree.join("scratch"), &["init", "-q", "-b", "main"]);

        for (body, expected) in [
            (
                r#"{"path":"scratch","kind":"directory","files":1}"#,
                StatusCode::CONFLICT,
            ),
            (r#"{"path":"scratch"}"#, StatusCode::UNPROCESSABLE_ENTITY),
        ] {
            let resp = app
                .clone()
                .oneshot(json_req("POST", "/api/v1/sessions/s1/git/discard", body))
                .await
                .unwrap();
            assert_eq!(resp.status(), expected, "{body}");
            assert!(worktree.join("scratch/.git").exists(), "{body}");
        }
        let resp = app
            .clone()
            .oneshot(json_req(
                "POST",
                "/api/v1/sessions/s1/git/discard",
                r#"{"path":"scratch","kind":"directory","files":1}"#,
            ))
            .await
            .unwrap();
        assert!(body_text(resp).await.contains("changed since you looked"));

        let resp = app
            .clone()
            .oneshot(json_req(
                "POST",
                "/api/v1/sessions/s1/git/discard",
                r#"{"path":"scratch","kind":"nested_repository"}"#,
            ))
            .await
            .unwrap();
        assert_eq!(resp.status(), StatusCode::OK);
        assert!(!worktree.join("scratch").exists());
    }

    /// A folder holding nothing but a repository has nothing to stage, since
    /// the repository is left out: the route refuses it (422 refused,
    /// with the sentence), not as a git failure, and stages nothing.
    #[tokio::test]
    async fn staging_a_folder_that_holds_only_a_repository_is_refused() {
        let (tmp, app, _state) = router_with_session_and_state().await;
        let worktree = tmp.path().join("wt");
        std::fs::create_dir_all(worktree.join("only/lib")).unwrap();
        std::fs::write(worktree.join("only/lib/own.txt"), "own\n").unwrap();
        run_git(&worktree.join("only/lib"), &["init", "-q", "-b", "main"]);

        let resp = app
            .clone()
            .oneshot(json_req(
                "POST",
                "/api/v1/sessions/s1/git/stage",
                r#"{"path":"only"}"#,
            ))
            .await
            .unwrap();

        let (status, headers, body) = read_answer(resp).await;
        assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY, "{body}");
        assert_eq!(
            headers.get("x-dux-reason").and_then(|v| v.to_str().ok()),
            Some("refused")
        );
        let text = body["message"].as_str().unwrap();
        assert!(
            text.contains("nothing in only/ to stage: it holds only repositories of their own"),
            "{body}"
        );
        assert!(
            body["segments"]
                .as_array()
                .is_some_and(|s| s.iter().any(|seg| seg["name"] == "only/")),
            "{body}"
        );
        let (staged, _) = dux_core::git::changed_files_for_display(&worktree).unwrap();
        assert!(staged.is_empty(), "{staged:?}");
    }

    /// In a batch, a folder holding nothing but a repository is refused on its
    /// own, with its sentence, and the rest of the batch is staged; a batch of
    /// nothing else is 422 refused carrying that sentence.
    #[tokio::test]
    async fn a_batch_stage_refuses_a_repositories_only_folder_and_stages_the_rest() {
        let (tmp, app, _state) = router_with_session_and_state().await;
        let worktree = tmp.path().join("wt");
        std::fs::create_dir_all(worktree.join("only/lib")).unwrap();
        std::fs::write(worktree.join("only/lib/own.txt"), "own\n").unwrap();
        run_git(&worktree.join("only/lib"), &["init", "-q", "-b", "main"]);
        std::fs::write(worktree.join("plain.txt"), "plain\n").unwrap();

        let resp = app
            .clone()
            .oneshot(json_req(
                "POST",
                "/api/v1/sessions/s1/git/stage-files",
                r#"{"paths":["only"]}"#,
            ))
            .await
            .unwrap();
        let (status, headers, body) = read_answer(resp).await;
        assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY, "{body}");
        assert_eq!(
            headers.get("x-dux-reason").and_then(|v| v.to_str().ok()),
            Some("refused")
        );
        assert!(
            body["message"]
                .as_str()
                .is_some_and(|m| m.contains("nothing in only/ to stage")),
            "{body}"
        );

        let resp = app
            .clone()
            .oneshot(json_req(
                "POST",
                "/api/v1/sessions/s1/git/stage-files",
                r#"{"paths":["only","plain.txt"]}"#,
            ))
            .await
            .unwrap();
        let (status, headers, json) = read_answer(resp).await;
        assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY, "{json}");
        assert_eq!(
            headers.get("x-dux-reason").and_then(|v| v.to_str().ok()),
            Some("refused")
        );
        assert_eq!(
            headers.get("x-dux-done").and_then(|v| v.to_str().ok()),
            Some("paths")
        );
        assert_eq!(json["done"], serde_json::json!(["plain.txt"]));
        assert_eq!(json["refused"], serde_json::json!(["only"]));
        assert!(
            json["reasons"]["only"]
                .as_str()
                .is_some_and(|reason| reason.contains("it holds only repositories of their own")),
            "{json}"
        );
        let (staged, _) = dux_core::git::changed_files_for_display(&worktree).unwrap();
        assert_eq!(
            staged.iter().map(|f| f.path.as_str()).collect::<Vec<_>>(),
            ["plain.txt"]
        );
    }

    // ── Folder children (`changes_routes`), tested here for the helpers ─────

    fn get_req(uri: &str) -> Request<axum::body::Body> {
        Request::builder()
            .method("GET")
            .uri(uri)
            .body(axum::body::Body::empty())
            .unwrap()
    }

    fn children_uri(dir: &str, side: &str) -> String {
        let dir: String = url_escape(dir);
        format!("/api/v1/sessions/s1/changes/children?dir={dir}&side={side}")
    }

    /// Percent-encode a query value, so a test can send any byte it likes.
    fn url_escape(raw: &str) -> String {
        raw.bytes()
            .map(|byte| match byte {
                b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' => {
                    char::from(byte).to_string()
                }
                other => format!("%{other:02X}"),
            })
            .collect()
    }

    fn child_paths(json: &serde_json::Value) -> Vec<String> {
        json["children"]
            .as_array()
            .unwrap()
            .iter()
            .map(|child| child["path"].as_str().unwrap().to_string())
            .collect()
    }

    /// A folded folder lists one level: its files as rows, its folders folded
    /// again with their counts, the same row shape the listing uses.
    #[tokio::test]
    async fn folder_children_lists_one_level_of_a_folded_folder() {
        let (tmp, app, _state) = router_with_session_and_state().await;
        let worktree = tmp.path().join("wt");
        std::fs::create_dir_all(worktree.join("node_modules/pkg0")).unwrap();
        std::fs::write(worktree.join("node_modules/pkg0/a.js"), "a\n").unwrap();
        std::fs::write(worktree.join("node_modules/pkg0/b.js"), "b\n").unwrap();
        std::fs::write(worktree.join("node_modules/top.js"), "t\n").unwrap();

        let resp = app
            .clone()
            .oneshot(get_req(&children_uri("node_modules", "unstaged")))
            .await
            .unwrap();
        assert_eq!(resp.status(), StatusCode::OK);
        let json: serde_json::Value = serde_json::from_str(&body_text(resp).await).unwrap();
        assert_eq!(json["dir"], "node_modules");
        assert_eq!(json["side"], "unstaged");
        assert_eq!(
            child_paths(&json),
            ["node_modules/pkg0", "node_modules/top.js"]
        );
        assert_eq!(json["children"][0]["kind"], "directory");
        assert_eq!(json["children"][0]["file_count"], 2);

        // A folder inside an expanded one expands the same way.
        let resp = app
            .clone()
            .oneshot(get_req(&children_uri("node_modules/pkg0", "unstaged")))
            .await
            .unwrap();
        assert_eq!(resp.status(), StatusCode::OK);
        let json: serde_json::Value = serde_json::from_str(&body_text(resp).await).unwrap();
        assert_eq!(
            child_paths(&json),
            ["node_modules/pkg0/a.js", "node_modules/pkg0/b.js"]
        );
    }

    /// A folder staged whole lists what the index holds, on the staged side.
    #[tokio::test]
    async fn folder_children_lists_a_staged_folder_from_the_index() {
        let (tmp, app, _state) = router_with_session_and_state().await;
        let worktree = tmp.path().join("wt");
        std::fs::create_dir_all(worktree.join("app")).unwrap();
        std::fs::write(worktree.join("app/a.rs"), "a\n").unwrap();
        run_git(&worktree, &["add", "app"]);

        let resp = app
            .clone()
            .oneshot(get_req(&children_uri("app", "staged")))
            .await
            .unwrap();
        assert_eq!(resp.status(), StatusCode::OK);
        let json: serde_json::Value = serde_json::from_str(&body_text(resp).await).unwrap();
        assert_eq!(child_paths(&json), ["app/a.rs"]);
        assert_eq!(json["children"][0]["status"], "A");

        // The same folder is not a row on the other side.
        let resp = app
            .clone()
            .oneshot(get_req(&children_uri("app", "unstaged")))
            .await
            .unwrap();
        assert_eq!(resp.status(), StatusCode::BAD_REQUEST);
    }

    /// A folder list is validated against the changes list the service
    /// already holds for the agent, so expanding (or refreshing) any number of
    /// folders runs no full status of its own; only a cold cache reads one.
    #[tokio::test]
    async fn folder_children_validate_against_the_cached_listing() {
        let (tmp, app, state) = router_with_session_and_state().await;
        let worktree = tmp.path().join("wt");
        std::fs::create_dir_all(worktree.join("node_modules/pkg0/deep")).unwrap();
        std::fs::write(worktree.join("node_modules/pkg0/deep/a.js"), "a\n").unwrap();
        std::fs::write(worktree.join("node_modules/top.js"), "t\n").unwrap();

        // Cold: nothing cached yet, so the first request reads a listing.
        let resp = app
            .clone()
            .oneshot(get_req(&children_uri("node_modules", "unstaged")))
            .await
            .unwrap();
        assert_eq!(resp.status(), StatusCode::OK);
        assert_eq!(state.changes.fresh_validation_reads(), 1);

        // Warm: the pane's own read fills the cache, and every folder after it
        // is validated against that.
        let resp = app
            .clone()
            .oneshot(get_req("/api/v1/sessions/s1/changes"))
            .await
            .unwrap();
        assert_eq!(resp.status(), StatusCode::OK);
        for dir in [
            "node_modules",
            "node_modules/pkg0",
            "node_modules/pkg0/deep",
        ] {
            let resp = app
                .clone()
                .oneshot(get_req(&children_uri(dir, "unstaged")))
                .await
                .unwrap();
            assert_eq!(resp.status(), StatusCode::OK, "{dir}");
        }
        assert_eq!(
            state.changes.fresh_validation_reads(),
            1,
            "no further full reads"
        );
    }

    /// The folder list is a changes read like any other, resolved from the
    /// agent's folder: a plain folder, one inside somebody else's repository
    /// (which git would answer for from the parent) and one that is gone all
    /// get the folder's own quiet sentence, never a listing and never a raw
    /// git failure.
    #[tokio::test]
    async fn folder_children_are_refused_where_the_changes_panel_is_quiet() {
        let (tmp, app, _state) = router_with_session_and_state().await;
        std::fs::remove_dir_all(tmp.path().join("doomed")).unwrap();
        for (agent, dir) in [
            ("sa1", "node_modules"),
            ("sa2", "node_modules"),
            ("sa2", "inside/node_modules"),
            ("sa3", "node_modules"),
        ] {
            let resp = app
                .clone()
                .oneshot(get_req(&format!(
                    "/api/v1/sessions/{agent}/changes/children?dir={}&side=unstaged",
                    url_escape(dir)
                )))
                .await
                .unwrap();
            let (status, headers, body) = read_answer(resp).await;
            assert_eq!(
                status,
                StatusCode::UNPROCESSABLE_ENTITY,
                "{agent} {dir}: {body}"
            );
            assert_eq!(
                headers.get("x-dux-reason").and_then(|v| v.to_str().ok()),
                Some("refused"),
                "{agent} {dir}: {body}"
            );
            let msg = body["message"].as_str().unwrap_or_default();
            assert!(!msg.contains("a.js"), "{agent} {dir}: {body}");
            assert!(
                !msg.contains("Could not list the folder"),
                "{agent} {dir}: {body}"
            );
        }
    }

    /// A folder staged whole and then deleted from disk is still a staged row,
    /// and what the index holds for it is still listable: the staged side
    /// answers from the index, so it does not need the folder on disk.
    #[tokio::test]
    async fn folder_children_lists_a_staged_folder_that_is_gone_from_disk() {
        let (tmp, app, _state) = router_with_session_and_state().await;
        let worktree = tmp.path().join("wt");
        std::fs::create_dir_all(worktree.join("build/sub")).unwrap();
        std::fs::write(worktree.join("build/a.o"), "a\n").unwrap();
        std::fs::write(worktree.join("build/sub/b.o"), "b\n").unwrap();
        run_git(&worktree, &["add", "build"]);
        std::fs::remove_dir_all(worktree.join("build")).unwrap();

        let resp = app
            .clone()
            .oneshot(get_req(&children_uri("build", "staged")))
            .await
            .unwrap();
        let status = resp.status();
        let body = body_text(resp).await;
        assert_eq!(status, StatusCode::OK, "{body}");
        let json: serde_json::Value = serde_json::from_str(&body).unwrap();
        assert_eq!(child_paths(&json), ["build/a.o", "build/sub"]);
    }

    /// A refusal names a file as a file, with no trailing slash.
    #[tokio::test]
    async fn folder_children_refusal_names_a_file_without_a_slash() {
        let (tmp, app, _state) = router_with_session_and_state().await;
        let worktree = tmp.path().join("wt");
        std::fs::create_dir_all(worktree.join("node_modules")).unwrap();
        std::fs::write(worktree.join("node_modules/top.js"), "t\n").unwrap();
        std::fs::write(worktree.join("node_modules/b.js"), "b\n").unwrap();

        let resp = app
            .clone()
            .oneshot(get_req(&children_uri("node_modules/top.js", "unstaged")))
            .await
            .unwrap();
        let (status, headers, body) = read_answer(resp).await;
        assert_eq!(status, StatusCode::BAD_REQUEST, "{body}");
        assert_eq!(
            headers.get("x-dux-reason").and_then(|v| v.to_str().ok()),
            Some("invalid")
        );
        assert_eq!(
            headers.get("x-dux-field").and_then(|v| v.to_str().ok()),
            Some("dir")
        );
        let msg = body["message"].as_str().unwrap();
        assert!(msg.contains("node_modules/top.js"), "{body}");
        assert!(!msg.contains("top.js/"), "{body}");
        assert!(
            body["segments"]
                .as_array()
                .is_some_and(|s| s.iter().any(|seg| seg["name"] == "node_modules/top.js")),
            "{body}"
        );
    }

    /// Only a folder the live listing shows (or one inside it that git lists
    /// something under) may be listed: a crafted path, a file, a tracked or
    /// missing folder, a path climbing out, one through a symlink, and a bad
    /// side are all refused, and nothing outside the worktree is ever read.
    #[tokio::test]
    async fn folder_children_refuses_anything_that_is_not_a_listed_folder() {
        let (tmp, app, _state) = router_with_session_and_state().await;
        let worktree = tmp.path().join("wt");
        std::fs::create_dir_all(worktree.join("node_modules/pkg0")).unwrap();
        std::fs::write(worktree.join("node_modules/pkg0/a.js"), "a\n").unwrap();
        std::fs::write(worktree.join("node_modules/top.js"), "t\n").unwrap();
        std::fs::create_dir_all(tmp.path().join("outside")).unwrap();
        std::fs::write(tmp.path().join("outside/secret.txt"), "s\n").unwrap();
        std::os::unix::fs::symlink(
            tmp.path().join("outside"),
            worktree.join("node_modules/link"),
        )
        .unwrap();

        for (dir, side) in [
            ("", "unstaged"),
            ("/", "unstaged"),
            ("..", "unstaged"),
            ("../outside", "unstaged"),
            ("node_modules/..", "unstaged"),
            ("node_modules/../..", "unstaged"),
            ("node_modules/./pkg0", "unstaged"),
            ("node_modules//pkg0", "unstaged"),
            ("/etc", "unstaged"),
            ("node_modules/top.js", "unstaged"),
            ("node_modules/link", "unstaged"),
            ("node_modules/missing", "unstaged"),
            ("f.txt", "unstaged"),
            (".git", "unstaged"),
            ("node_modules", "sideways"),
        ] {
            let resp = app
                .clone()
                .oneshot(get_req(&children_uri(dir, side)))
                .await
                .unwrap();
            let status = resp.status();
            let body = body_text(resp).await;
            assert_eq!(status, StatusCode::BAD_REQUEST, "{dir:?} {side}: {body}");
            assert!(!body.contains("secret.txt"), "{dir:?}: {body}");
        }

        let resp = app
            .clone()
            .oneshot(get_req(
                "/api/v1/sessions/nobody/changes/children?dir=node_modules&side=unstaged",
            ))
            .await
            .unwrap();
        assert_eq!(resp.status(), StatusCode::NOT_FOUND);
    }

    /// A folder delete carries how many files the dialog said would go: more
    /// now is refused, fewer goes, and the answer says how many actually went.
    /// A folder confirmation without a count is no confirmation at all.
    #[tokio::test]
    async fn a_folder_discard_is_held_to_the_count_it_confirmed() {
        let (tmp, app, _state) = router_with_session_and_state().await;
        let worktree = tmp.path().join("wt");
        for name in ["a", "b", "c", "d", "e"] {
            std::fs::create_dir_all(worktree.join("out")).unwrap();
            std::fs::write(worktree.join(format!("out/{name}.js")), "x\n").unwrap();
        }

        for (body, expected) in [
            (
                r#"{"path":"out","kind":"directory","files":3}"#,
                StatusCode::CONFLICT,
            ),
            (
                r#"{"path":"out","kind":"directory"}"#,
                StatusCode::UNPROCESSABLE_ENTITY,
            ),
        ] {
            let resp = app
                .clone()
                .oneshot(json_req("POST", "/api/v1/sessions/s1/git/discard", body))
                .await
                .unwrap();
            assert_eq!(resp.status(), expected, "{body}");
            assert!(worktree.join("out/e.js").exists(), "{body}");
        }
        let resp = app
            .clone()
            .oneshot(json_req(
                "POST",
                "/api/v1/sessions/s1/git/discard",
                r#"{"path":"out","kind":"directory","files":3}"#,
            ))
            .await
            .unwrap();
        assert!(body_text(resp).await.contains("it now holds 5 files"));

        let resp = app
            .clone()
            .oneshot(json_req(
                "POST",
                "/api/v1/sessions/s1/git/discard",
                r#"{"path":"out","kind":"directory","files":9}"#,
            ))
            .await
            .unwrap();
        assert_eq!(resp.status(), StatusCode::OK);
        let json: serde_json::Value = serde_json::from_str(&body_text(resp).await).unwrap();
        assert_eq!(json["files_deleted"], 5);
        assert!(!worktree.join("out").exists());
    }

    /// The TRACKED file `f.txt` has been replaced in the working tree by a
    /// folder of the same name holding a repository of its own (a clone with
    /// its history). git lists only ` D f.txt`, so the browser offers discard
    /// as restoring one file, and confirms it as a file. `git checkout --
    /// f.txt` would remove the folder in the way recursively, so the route
    /// keeps the nested repository rather than deleting it with no repository
    /// confirmation.
    #[tokio::test]
    async fn a_tracked_file_discard_never_deletes_the_folder_that_took_its_place() {
        let (tmp, app, _state) = router_with_session_and_state().await;
        let worktree = tmp.path().join("wt");
        std::fs::remove_file(worktree.join("f.txt")).unwrap();
        let nested = worktree.join("f.txt");
        std::fs::create_dir_all(&nested).unwrap();
        run_git(&nested, &["init", "-q", "-b", "main"]);
        std::fs::write(nested.join("own.txt"), "own\n").unwrap();
        run_git(&nested, &["add", "own.txt"]);
        run_git(
            &nested,
            &[
                "-c",
                "user.name=t",
                "-c",
                "user.email=t@t",
                "commit",
                "-q",
                "-m",
                "own",
            ],
        );
        let resp = app
            .clone()
            .oneshot(json_req(
                "POST",
                "/api/v1/sessions/s1/git/discard",
                r#"{"path":"f.txt","kind":"file"}"#,
            ))
            .await
            .unwrap();
        let status = resp.status();
        let body = body_text(resp).await;
        assert!(
            nested.join(".git").exists(),
            "a discard confirmed as one file deleted the repository that took its place \
             ({status}: {body})"
        );
    }

    /// A file row confirmed as a file, which a folder has since replaced, is
    /// refused and the folder is left alone; so is the same request from an
    /// older client that sends no kind at all.
    #[tokio::test]
    async fn a_discard_confirmed_for_a_file_is_refused_when_a_folder_took_its_place() {
        let (tmp, app, _state) = router_with_session_and_state().await;
        let worktree = tmp.path().join("wt");
        std::fs::create_dir_all(worktree.join("x")).unwrap();
        std::fs::write(worktree.join("x/a.txt"), "a\n").unwrap();

        for (body, expected) in [
            (r#"{"path":"x","kind":"file"}"#, StatusCode::CONFLICT),
            (r#"{"path":"x"}"#, StatusCode::UNPROCESSABLE_ENTITY),
        ] {
            let resp = app
                .clone()
                .oneshot(json_req("POST", "/api/v1/sessions/s1/git/discard", body))
                .await
                .unwrap();
            assert_eq!(resp.status(), expected, "{body}");
            assert!(worktree.join("x/a.txt").exists(), "{body}");
        }
        let resp = app
            .clone()
            .oneshot(json_req(
                "POST",
                "/api/v1/sessions/s1/git/discard",
                r#"{"path":"x","kind":"file"}"#,
            ))
            .await
            .unwrap();
        assert!(body_text(resp).await.contains("changed since you looked"));

        std::fs::write(worktree.join("loose.txt"), "l\n").unwrap();
        let resp = app
            .clone()
            .oneshot(json_req(
                "POST",
                "/api/v1/sessions/s1/git/discard",
                r#"{"path":"loose.txt","kind":"file"}"#,
            ))
            .await
            .unwrap();
        assert_eq!(resp.status(), StatusCode::OK);
        assert!(!worktree.join("loose.txt").exists());
    }

    /// Staging a folder stages its files and leaves the repositories inside it
    /// out; both stage routes say how many they left out, so the browser can.
    #[tokio::test]
    async fn staging_a_folder_leaves_its_repositories_out_and_says_so() {
        let (tmp, app, _state) = router_with_session_and_state().await;
        let worktree = tmp.path().join("wt");
        std::fs::create_dir_all(worktree.join("vendor/lib")).unwrap();
        std::fs::write(worktree.join("vendor/x.js"), "x\n").unwrap();
        run_git(&worktree.join("vendor/lib"), &["init", "-q", "-b", "main"]);
        std::fs::write(worktree.join("vendor/lib/own.txt"), "own\n").unwrap();
        run_git(&worktree.join("vendor/lib"), &["add", "own.txt"]);
        run_git(
            &worktree.join("vendor/lib"),
            &[
                "-c",
                "user.name=t",
                "-c",
                "user.email=t@t",
                "commit",
                "-q",
                "-m",
                "own",
            ],
        );
        run_git(
            &worktree,
            &["worktree", "add", "-q", "-b", "side", "vendor/wt"],
        );

        for (route, body) in [
            ("stage", r#"{"path":"vendor"}"#),
            ("stage-files", r#"{"paths":["vendor"]}"#),
        ] {
            // The engine's own listing of the worktree holds `index.lock` in its lane turn.
            let unstage_in = worktree.clone();
            tokio::task::spawn_blocking(move || {
                let _turn = dux_core::changes_lane::ticket(&unstage_in).wait();
                run_git(&unstage_in, &["reset", "-q"]);
            })
            .await
            .unwrap();
            let resp = app
                .clone()
                .oneshot(json_req(
                    "POST",
                    &format!("/api/v1/sessions/s1/git/{route}"),
                    body,
                ))
                .await
                .unwrap();
            assert_eq!(resp.status(), StatusCode::OK, "{route}");
            let parsed: serde_json::Value = serde_json::from_str(&body_text(resp).await).unwrap();
            assert_eq!(parsed["left_out_repositories"], 1, "{route}: {parsed}");
            assert_eq!(parsed["left_out_worktrees"], 1, "{route}: {parsed}");
            let index = std::process::Command::new("git")
                .args([
                    "-C",
                    worktree.to_string_lossy().as_ref(),
                    "ls-files",
                    "--stage",
                ])
                .output()
                .unwrap();
            let index = String::from_utf8_lossy(&index.stdout);
            assert!(!index.contains("160000"), "{route}: {index}");
            assert!(index.contains("vendor/x.js"), "{route}: {index}");
        }
    }

    /// A worktree of this same repository placed inside the worktree is the
    /// worktree manager's: both stage routes refuse it with a sentence, as a
    /// refusal rather than a failure, and nothing reaches the index.
    #[tokio::test]
    async fn staging_a_linked_worktree_is_refused_by_both_routes() {
        let (tmp, app, _state) = router_with_session_and_state().await;
        let worktree = tmp.path().join("wt");
        run_git(
            &worktree,
            &["worktree", "add", "-q", "-b", "side", "inner-wt"],
        );

        for (route, body) in [
            ("stage", r#"{"path":"inner-wt"}"#),
            ("stage-files", r#"{"paths":["inner-wt"]}"#),
        ] {
            let resp = app
                .clone()
                .oneshot(json_req(
                    "POST",
                    &format!("/api/v1/sessions/s1/git/{route}"),
                    body,
                ))
                .await
                .unwrap();
            assert_eq!(resp.status(), StatusCode::UNPROCESSABLE_ENTITY, "{route}");
            assert_eq!(
                resp.headers()
                    .get("x-dux-reason")
                    .and_then(|v| v.to_str().ok()),
                Some("refused"),
                "{route}"
            );
            assert!(
                body_text(resp).await.contains("worktree manager"),
                "{route}"
            );
        }
        let (staged, _) = tokio::task::spawn_blocking(move || {
            dux_core::git::changed_files_for_display(&worktree).unwrap()
        })
        .await
        .unwrap();
        assert!(staged.is_empty(), "{staged:?}");
    }

    /// A folder row answers only for what git lists inside it: an ignored file
    /// or a missing one is refused by every route, and the ignored file stays.
    #[tokio::test]
    async fn a_path_inside_a_folder_that_git_does_not_list_is_refused() {
        let (tmp, app, _state) = router_with_session_and_state().await;
        let worktree = tmp.path().join("wt");
        std::fs::write(worktree.join(".gitignore"), "*.env\n").unwrap();
        run_git(&worktree, &["add", ".gitignore"]);
        run_git(&worktree, &["commit", "-q", "-m", "ignore"]);
        std::fs::create_dir_all(worktree.join("build")).unwrap();
        std::fs::write(worktree.join("build/app.js"), "a\n").unwrap();
        std::fs::write(worktree.join("build/secret.env"), "SECRET=1\n").unwrap();

        for (route, body) in [
            ("discard", r#"{"path":"build/secret.env"}"#),
            ("discard", r#"{"path":"build/nope.js"}"#),
            ("stage", r#"{"path":"build/secret.env"}"#),
        ] {
            let resp = app
                .clone()
                .oneshot(json_req(
                    "POST",
                    &format!("/api/v1/sessions/s1/git/{route}"),
                    body,
                ))
                .await
                .unwrap();
            assert_eq!(resp.status(), StatusCode::CONFLICT, "{route} {body}");
            assert_eq!(
                resp.headers()
                    .get("x-dux-reason")
                    .and_then(|v| v.to_str().ok()),
                Some("changed"),
                "{route} {body}"
            );
            assert_eq!(
                resp.headers()
                    .get("x-dux-subject")
                    .and_then(|v| v.to_str().ok()),
                Some("file"),
                "{route} {body}"
            );
        }
        assert!(worktree.join("build/secret.env").exists());

        let resp = app
            .clone()
            .oneshot(json_req(
                "POST",
                "/api/v1/sessions/s1/git/stage-files",
                r#"{"paths":["build/app.js","build/nope.js","build/secret.env"]}"#,
            ))
            .await
            .unwrap();
        let (status, headers, parsed) = read_answer(resp).await;
        assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY, "{parsed}");
        assert_eq!(
            headers.get("x-dux-reason").and_then(|v| v.to_str().ok()),
            Some("refused")
        );
        assert_eq!(
            headers.get("x-dux-done").and_then(|v| v.to_str().ok()),
            Some("paths")
        );
        assert_eq!(parsed["done"], serde_json::json!(["build/app.js"]));
        assert_eq!(
            parsed["refused"],
            serde_json::json!(["build/nope.js", "build/secret.env"])
        );
    }

    /// The unstage batch is the mirror image: it names what it reset, leaves
    /// nothing in `refused`, and refreshes the changed files exactly once.
    #[tokio::test]
    async fn unstage_files_unstages_every_named_path_and_refreshes_once() {
        let (tmp, app, state) = router_with_session_and_state().await;
        let worktree = tmp.path().join("wt");
        dirty_three(&worktree);
        run_git(&worktree, &["add", "--", "f.txt", "second.txt"]);

        let resp = app
            .clone()
            .oneshot(json_req(
                "POST",
                "/api/v1/sessions/s1/git/unstage-files",
                r#"{"paths":["f.txt","second.txt"]}"#,
            ))
            .await
            .unwrap();
        assert_eq!(resp.status(), StatusCode::OK);
        let parsed: serde_json::Value = serde_json::from_str(&body_text(resp).await).unwrap();
        assert_eq!(parsed["done"], serde_json::json!(["f.txt", "second.txt"]));
        assert_eq!(parsed["refused"], serde_json::json!([]));

        let staged = tokio::task::spawn_blocking(move || {
            let (staged, _) = dux_core::git::changed_files_for_display(&worktree).unwrap();
            staged.into_iter().map(|f| f.path).collect::<Vec<_>>()
        })
        .await
        .unwrap();
        assert!(
            staged.is_empty(),
            "both paths should have left the index: {staged:?}"
        );
        assert_eq!(
            state.engine.refresh_requests().len(),
            1,
            "a batch must refresh the changed files exactly once",
        );
    }

    /// The batch routes carry their own body limit, so an oversized request is
    /// rejected by the layer before any handler allocates it.
    #[tokio::test]
    async fn a_batch_body_over_the_size_cap_is_rejected() {
        let (_tmp, app, _state) = router_with_session_and_state().await;
        let filler = "x".repeat(MAX_BATCH_BODY_BYTES + 1);
        let body = serde_json::json!({ "paths": [filler] }).to_string();
        assert!(body.len() > MAX_BATCH_BODY_BYTES);
        let resp = app
            .clone()
            .oneshot(json_req(
                "POST",
                "/api/v1/sessions/s1/git/stage-files",
                &body,
            ))
            .await
            .unwrap();
        assert_eq!(resp.status(), StatusCode::PAYLOAD_TOO_LARGE);
    }

    /// A path that left the section between the click and the request must not
    /// take the rest of the batch down with it: the route acts on what it can
    /// and says what it could not.
    #[tokio::test]
    async fn stage_files_partitions_and_names_what_it_refused() {
        let (tmp, app, _state) = router_with_session_and_state().await;
        let worktree = tmp.path().join("wt");
        dirty_three(&worktree);

        let resp = app
            .clone()
            .oneshot(json_req(
                "POST",
                "/api/v1/sessions/s1/git/stage-files",
                r#"{"paths":["f.txt","ghost.txt"]}"#,
            ))
            .await
            .unwrap();
        let (status, headers, parsed) = read_answer(resp).await;
        assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY, "{parsed}");
        assert_eq!(
            headers.get("x-dux-reason").and_then(|v| v.to_str().ok()),
            Some("refused")
        );
        assert_eq!(
            headers.get("x-dux-done").and_then(|v| v.to_str().ok()),
            Some("paths")
        );
        assert_eq!(parsed["done"], serde_json::json!(["f.txt"]));
        assert_eq!(parsed["refused"], serde_json::json!(["ghost.txt"]));
    }

    /// Section-scoped: unstage validates against the STAGED list, so a file that
    /// is merely modified is refused rather than quietly reset.
    #[tokio::test]
    async fn unstage_files_validates_against_the_staged_section() {
        let (tmp, app, _state) = router_with_session_and_state().await;
        let worktree = tmp.path().join("wt");
        dirty_three(&worktree);

        let resp = app
            .clone()
            .oneshot(json_req(
                "POST",
                "/api/v1/sessions/s1/git/unstage-files",
                r#"{"paths":["f.txt"]}"#,
            ))
            .await
            .unwrap();
        assert_eq!(resp.status(), StatusCode::CONFLICT);
        assert_eq!(
            resp.headers()
                .get("x-dux-reason")
                .and_then(|v| v.to_str().ok()),
            Some("changed")
        );
        assert_eq!(
            resp.headers()
                .get("x-dux-subject")
                .and_then(|v| v.to_str().ok()),
            Some("paths")
        );
        let body = body_text(resp).await;
        assert!(
            body.contains("f.txt"),
            "the refusal must name the path it could not act on: {body}"
        );
    }

    /// An empty list is a client bug, and git reads "no pathspec" as the whole
    /// index, so it never reaches git.
    #[tokio::test]
    async fn stage_files_refuses_an_empty_list() {
        let (_tmp, app, _state) = router_with_session_and_state().await;
        let resp = app
            .clone()
            .oneshot(json_req(
                "POST",
                "/api/v1/sessions/s1/git/stage-files",
                r#"{"paths":[]}"#,
            ))
            .await
            .unwrap();
        assert_eq!(resp.status(), StatusCode::BAD_REQUEST);
    }

    #[tokio::test]
    async fn stage_files_refuses_a_batch_over_the_count_cap_with_a_sentence() {
        let (_tmp, app, _state) = router_with_session_and_state().await;
        let paths: Vec<String> = (0..=MAX_BATCH_PATHS).map(|i| format!("f{i}.txt")).collect();
        let body = serde_json::json!({ "paths": paths }).to_string();
        let resp = app
            .clone()
            .oneshot(json_req(
                "POST",
                "/api/v1/sessions/s1/git/stage-files",
                &body,
            ))
            .await
            .unwrap();
        assert_eq!(resp.status(), StatusCode::PAYLOAD_TOO_LARGE);
        assert_eq!(
            resp.headers()
                .get("x-dux-reason")
                .and_then(|v| v.to_str().ok()),
            Some("too-large")
        );
        let text = body_text(resp).await;
        assert!(
            text.contains(&MAX_BATCH_PATHS.to_string()),
            "the refusal must say what the limit is: {text}"
        );
    }

    /// The workspace chokepoint answers before any git runs: a standalone agent
    /// whose folder has no repository cannot stage anything.
    #[tokio::test]
    async fn stage_files_in_a_folder_with_no_repository_is_refused() {
        let (_tmp, app, _state) = router_with_session_and_state().await;
        let resp = app
            .clone()
            .oneshot(json_req(
                "POST",
                "/api/v1/sessions/sa1/git/stage-files",
                r#"{"paths":["f.txt"]}"#,
            ))
            .await
            .unwrap();
        assert_eq!(resp.status(), StatusCode::UNPROCESSABLE_ENTITY);
        assert_eq!(
            resp.headers()
                .get("x-dux-reason")
                .and_then(|v| v.to_str().ok()),
            Some("refused")
        );
    }

    #[test]
    fn the_stale_selection_refusal_counts_the_files() {
        assert_eq!(
            no_selected_files_left_prose(1, Section::Staged, "a.rs").plain(),
            "The selected file a.rs is not in this worktree's staged changes any more. Refresh \
             the changes and try again."
        );
        assert_eq!(
            no_selected_files_left_prose(3, Section::Unstaged, "a.rs").plain(),
            "None of the 3 selected files are in this worktree's unstaged changes any more, \
             starting with a.rs. Refresh the changes and try again."
        );
    }

    /// The one occupancy check also decides every destructive file operation,
    /// the changes pane's folder and nested-repo discards included: the web
    /// changes pane's discard route asks it before deleting an untracked
    /// folder whole, so a standalone agent whose folder sits untracked inside
    /// the worktree keeps its folder (dux never removes a standalone agent's
    /// folder).
    #[tokio::test]
    async fn web_discard_does_not_delete_a_standalone_agents_folder() {
        let tmp = dux_core::test_scratch::ScratchDir::new();
        let root = tmp.path().to_path_buf();
        let wt = root.join("wt");
        std::fs::create_dir_all(&wt).unwrap();
        run_git(&wt, &["init", "-q", "-b", "main"]);
        run_git(&wt, &["config", "user.email", "t@example.com"]);
        run_git(&wt, &["config", "user.name", "t"]);
        std::fs::write(wt.join("f.txt"), "line1\n").unwrap();
        run_git(&wt, &["add", "f.txt"]);
        run_git(&wt, &["commit", "-q", "-m", "init"]);
        let scratch = wt.join("scratch");
        std::fs::create_dir_all(&scratch).unwrap();
        std::fs::write(scratch.join("notes.md"), "the standalone agent's work\n").unwrap();
        let paths = crate::test_support::test_paths(&root);
        std::fs::create_dir_all(&paths.worktrees_root).unwrap();
        {
            let store = dux_core::storage::SessionStore::open(&paths.sessions_db_path).unwrap();
            store
                .upsert_project(&dux_core::config::ProjectConfig {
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
                .create_session(&standalone_session(
                    "s-alone",
                    scratch.to_string_lossy().as_ref(),
                ))
                .unwrap();
        }
        let engine = crate::test_support::bootstrap_test_engine(&paths).unwrap();
        let handle = crate::test_support::spawn_test_engine(engine, &tmp);
        let app = crate::server::build_app(
            handle,
            Router::new(),
            crate::server::RouterParams::plain_http(),
        );
        let resp = app
            .clone()
            .oneshot(json_req(
                "POST",
                "/api/v1/sessions/s1/git/discard",
                r#"{"path":"scratch","kind":"directory","files":1}"#,
            ))
            .await
            .unwrap();
        let status = resp.status();
        let text = body_text(resp).await;
        assert!(
            scratch.join("notes.md").exists(),
            "the web changes pane deleted standalone agent s-alone's folder {} \
             (answered {status}: {text})",
            scratch.display()
        );
        assert_eq!(status, StatusCode::CONFLICT, "{text}");
    }

    async fn read_answer(resp: Response) -> (StatusCode, axum::http::HeaderMap, serde_json::Value) {
        let status = resp.status();
        let headers = resp.headers().clone();
        let text = body_text(resp).await;
        let json = serde_json::from_str(&text).unwrap_or_else(|err| {
            panic!("expected JSON answer (status {status}), got {text:?}: {err}");
        });
        (status, headers, json)
    }

    fn hdr<'a>(headers: &'a axum::http::HeaderMap, name: &str) -> Option<&'a str> {
        headers.get(name).and_then(|v| v.to_str().ok())
    }

    async fn get_answer(
        app: &axum::Router,
        uri: &str,
    ) -> (StatusCode, axum::http::HeaderMap, serde_json::Value) {
        read_answer(app.clone().oneshot(get_req(uri)).await.unwrap()).await
    }

    async fn post_answer(
        app: &axum::Router,
        uri: &str,
        payload: &str,
    ) -> (StatusCode, axum::http::HeaderMap, serde_json::Value) {
        read_answer(
            app.clone()
                .oneshot(json_req("POST", uri, payload))
                .await
                .unwrap(),
        )
        .await
    }

    #[tokio::test]
    async fn changes_and_children_reads_follow_the_answer_scheme() {
        let (tmp, app, state) = router_with_session_and_state().await;
        let worktree = tmp.path().join("wt");
        std::fs::remove_dir_all(tmp.path().join("doomed")).unwrap();

        for uri in [
            "/api/v1/sessions/nobody/changes",
            "/api/v1/sessions/nobody/changes/children?dir=node_modules&side=unstaged",
        ] {
            let (status, headers, body) = get_answer(&app, uri).await;
            assert_eq!(status, StatusCode::NOT_FOUND, "{uri}: {body}");
            assert_eq!(hdr(&headers, "x-dux-reason"), Some("unknown"), "{uri}");
            assert_eq!(hdr(&headers, "x-dux-subject"), Some("session"), "{uri}");
            assert_eq!(body["error"], "unknown");
        }

        let (status, headers, body) =
            get_answer(&app, &children_uri("node_modules", "sideways")).await;
        assert_eq!(status, StatusCode::BAD_REQUEST, "{body}");
        assert_eq!(hdr(&headers, "x-dux-reason"), Some("invalid"));
        assert_eq!(hdr(&headers, "x-dux-field"), Some("side"));

        for dir in ["../outside", "missing_dir"] {
            let (status, headers, body) = get_answer(&app, &children_uri(dir, "unstaged")).await;
            assert_eq!(status, StatusCode::BAD_REQUEST, "{dir}: {body}");
            assert_eq!(hdr(&headers, "x-dux-reason"), Some("invalid"), "{dir}");
            assert_eq!(hdr(&headers, "x-dux-field"), Some("dir"), "{dir}");
            let msg = body["message"].as_str().unwrap();
            assert!(
                msg.chars().next().is_some_and(char::is_uppercase) && msg.ends_with('.'),
                "{dir}: {body}"
            );
            assert!(
                body["segments"]
                    .as_array()
                    .is_some_and(|s| s.iter().any(|seg| seg["name"] == dir)),
                "{dir}: {body}"
            );
        }

        let deleting_id = "deleting-agent";
        let op_id = "op-deleting";
        state.engine.operations().open(
            op_id,
            dux_core::operations::OperationKind::AgentDelete,
            dux_core::operations::OperationPolicy {
                unknown_after: std::time::Duration::from_secs(60),
                retention: std::time::Duration::from_secs(60),
            },
            std::time::Instant::now(),
        );
        state
            .engine
            .operations()
            .admit(
                Some(op_id),
                &[],
                &[dux_core::operations::Hold::exclusive(
                    dux_core::engine::InFlightKey::Agent(deleting_id.to_string()),
                )],
            )
            .unwrap();
        for uri in [
            format!("/api/v1/sessions/{deleting_id}/changes"),
            format!("/api/v1/sessions/{deleting_id}/changes/children?dir=sub&side=unstaged"),
        ] {
            let (status, headers, body) = get_answer(&app, &uri).await;
            assert_eq!(status, StatusCode::CONFLICT, "{uri}: {body}");
            assert_eq!(hdr(&headers, "x-dux-reason"), Some("in-the-way"), "{uri}");
            assert_eq!(hdr(&headers, "x-dux-operation"), Some(op_id), "{uri}");
        }

        break_the_index(&worktree);
        for uri in [
            "/api/v1/sessions/s1/changes",
            "/api/v1/sessions/s1/changes/children?dir=sub&side=unstaged",
        ] {
            let (status, headers, body) = get_answer(&app, uri).await;
            assert_eq!(status, StatusCode::SERVICE_UNAVAILABLE, "{uri}: {body}");
            assert_eq!(hdr(&headers, "x-dux-reason"), Some("unavailable"), "{uri}");
            assert!(headers.get("retry-after").is_some(), "{uri}");
            assert_eq!(body["error"], "unavailable");
            let msg = body["message"].as_str().unwrap();
            assert!(
                msg.chars().next().is_some_and(char::is_uppercase) && msg.ends_with('.'),
                "{uri}: {body}"
            );
        }
    }

    #[tokio::test]
    async fn quiet_folder_changes_stay_200_while_children_and_refresh_refuse() {
        let (tmp, app, _state) = router_with_session_and_state().await;
        std::fs::remove_dir_all(tmp.path().join("doomed")).unwrap();

        for uri in [
            "/api/v1/sessions/sa1/changes",
            "/api/v1/sessions/sa3/changes",
        ] {
            let (status, _headers, body) = get_answer(&app, uri).await;
            assert_eq!(status, StatusCode::OK, "{uri}: {body}");
            assert_eq!(body["staged"], serde_json::json!([]), "{uri}: {body}");
            assert_eq!(body["unstaged"], serde_json::json!([]), "{uri}: {body}");
        }

        for uri in [
            "/api/v1/sessions/sa1/changes/children?dir=sub&side=unstaged",
            "/api/v1/sessions/sa3/changes/children?dir=sub&side=unstaged",
        ] {
            let (status, headers, body) = get_answer(&app, uri).await;
            assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY, "{uri}: {body}");
            assert_eq!(hdr(&headers, "x-dux-reason"), Some("refused"), "{uri}");
            assert_eq!(body["error"], "refused");
        }

        for uri in [
            "/api/v1/sessions/sa1/git/refresh-changes",
            "/api/v1/sessions/sa3/git/refresh-changes",
        ] {
            let (status, headers, body) = post_answer(&app, uri, "{}").await;
            assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY, "{uri}: {body}");
            assert_eq!(hdr(&headers, "x-dux-reason"), Some("refused"), "{uri}");
            assert_eq!(body["error"], "refused");
        }
    }

    #[tokio::test]
    async fn single_file_git_routes_follow_the_answer_scheme() {
        let (tmp, app, _state) = router_with_session_and_state().await;
        let worktree = tmp.path().join("wt");

        for (route, payload) in [
            ("stage", r#"{"path":"f.txt"}"#),
            ("unstage", r#"{"path":"f.txt"}"#),
            ("discard", r#"{"path":"f.txt","kind":"file"}"#),
        ] {
            let uri = format!("/api/v1/sessions/nobody/git/{route}");
            let (status, headers, body) = post_answer(&app, &uri, payload).await;
            assert_eq!(status, StatusCode::NOT_FOUND, "{route}: {body}");
            assert_eq!(hdr(&headers, "x-dux-reason"), Some("unknown"));
            assert_eq!(hdr(&headers, "x-dux-subject"), Some("session"));
        }

        let (status, headers, body) =
            post_answer(&app, "/api/v1/sessions/s1/git/stage", "{bad").await;
        assert_eq!(status, StatusCode::BAD_REQUEST, "{body}");
        assert_eq!(hdr(&headers, "x-dux-reason"), Some("invalid"));

        for route in ["stage", "unstage", "discard"] {
            let uri = format!("/api/v1/sessions/sa1/git/{route}");
            let (status, headers, body) = post_answer(&app, &uri, r#"{"path":"f.txt"}"#).await;
            assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY, "{route}: {body}");
            assert_eq!(hdr(&headers, "x-dux-reason"), Some("refused"));
        }

        for (route, path) in [
            ("stage", "../outside"),
            ("stage", ""),
            ("unstage", "../outside"),
            ("discard", "../outside"),
        ] {
            let uri = format!("/api/v1/sessions/s1/git/{route}");
            let payload = serde_json::json!({ "path": path }).to_string();
            let (status, headers, body) = post_answer(&app, &uri, &payload).await;
            assert_eq!(status, StatusCode::BAD_REQUEST, "{route} {path:?}: {body}");
            assert_eq!(hdr(&headers, "x-dux-reason"), Some("invalid"));
            assert_eq!(hdr(&headers, "x-dux-field"), Some("path"));
        }

        for route in ["stage", "unstage", "discard"] {
            let uri = format!("/api/v1/sessions/s1/git/{route}");
            let (status, headers, body) =
                post_answer(&app, &uri, r#"{"path":"f.txt","kind":"file"}"#).await;
            assert_eq!(status, StatusCode::CONFLICT, "{route}: {body}");
            assert_eq!(hdr(&headers, "x-dux-reason"), Some("changed"));
            assert_eq!(hdr(&headers, "x-dux-subject"), Some("file"));
            assert!(
                body["segments"]
                    .as_array()
                    .is_some_and(|s| s.iter().any(|seg| seg["name"] == "f.txt")),
                "{route}: {body}"
            );
        }

        std::fs::write(worktree.join("f.txt"), "changed\n").unwrap();
        run_git(&worktree, &["add", "f.txt"]);
        let (status, headers, body) = post_answer(
            &app,
            "/api/v1/sessions/s1/git/discard",
            r#"{"path":"f.txt","kind":"file"}"#,
        )
        .await;
        assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY, "{body}");
        assert_eq!(hdr(&headers, "x-dux-reason"), Some("refused"));

        std::fs::write(worktree.join(".git/index.lock"), "").unwrap();
        let (status, headers, body) = post_answer(
            &app,
            "/api/v1/sessions/s1/git/unstage",
            r#"{"path":"f.txt"}"#,
        )
        .await;
        std::fs::remove_file(worktree.join(".git/index.lock")).unwrap();
        assert_eq!(status, StatusCode::CONFLICT, "{body}");
        assert_eq!(hdr(&headers, "x-dux-reason"), Some("in-the-way"));
        assert!(headers.get("retry-after").is_some(), "{body}");
    }

    #[tokio::test]
    async fn batch_git_routes_follow_the_answer_scheme() {
        let (tmp, app, _state) = router_with_session_and_state().await;
        let worktree = tmp.path().join("wt");
        dirty_three(&worktree);

        let (status, headers, body) = post_answer(
            &app,
            "/api/v1/sessions/s1/git/stage-files",
            r#"{"paths":[]}"#,
        )
        .await;
        assert_eq!(status, StatusCode::BAD_REQUEST, "{body}");
        assert_eq!(hdr(&headers, "x-dux-reason"), Some("invalid"));
        assert_eq!(hdr(&headers, "x-dux-field"), Some("paths"));

        let paths: Vec<String> = (0..=MAX_BATCH_PATHS).map(|i| format!("f{i}.txt")).collect();
        let payload = serde_json::json!({ "paths": paths }).to_string();
        let (status, headers, body) =
            post_answer(&app, "/api/v1/sessions/s1/git/stage-files", &payload).await;
        assert_eq!(status, StatusCode::PAYLOAD_TOO_LARGE, "{body}");
        assert_eq!(hdr(&headers, "x-dux-reason"), Some("too-large"));

        let payload =
            serde_json::json!({ "paths": ["x".repeat(MAX_BATCH_BODY_BYTES + 1)] }).to_string();
        let (status, headers, body) =
            post_answer(&app, "/api/v1/sessions/s1/git/stage-files", &payload).await;
        assert_eq!(status, StatusCode::PAYLOAD_TOO_LARGE, "{body}");
        assert_eq!(hdr(&headers, "x-dux-reason"), Some("too-large"));

        let (status, headers, body) = post_answer(
            &app,
            "/api/v1/sessions/s1/git/unstage-files",
            r#"{"paths":["f.txt"]}"#,
        )
        .await;
        assert_eq!(status, StatusCode::CONFLICT, "{body}");
        assert_eq!(hdr(&headers, "x-dux-reason"), Some("changed"));
        assert_eq!(hdr(&headers, "x-dux-subject"), Some("paths"));

        let (status, headers, body) = post_answer(
            &app,
            "/api/v1/sessions/s1/git/stage-files",
            r#"{"paths":["f.txt","ghost.txt"]}"#,
        )
        .await;
        assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY, "{body}");
        assert_eq!(hdr(&headers, "x-dux-reason"), Some("refused"));
        assert_eq!(hdr(&headers, "x-dux-done"), Some("paths"));
        assert_eq!(body["done"], serde_json::json!(["f.txt"]));
        assert_eq!(body["refused"], serde_json::json!(["ghost.txt"]));

        std::fs::create_dir_all(worktree.join("only/lib")).unwrap();
        std::fs::write(worktree.join("only/lib/own.txt"), "own\n").unwrap();
        run_git(&worktree.join("only/lib"), &["init", "-q", "-b", "main"]);
        let (status, headers, body) = post_answer(
            &app,
            "/api/v1/sessions/s1/git/stage-files",
            r#"{"paths":["only"]}"#,
        )
        .await;
        assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY, "{body}");
        assert_eq!(hdr(&headers, "x-dux-reason"), Some("refused"));
        assert_eq!(headers.get("x-dux-done"), None);
    }

    /// A hook's refusal reaches the browser as its reason lines on one line, with
    /// git's advice dropped and the output cut past the limit with a pointer to
    /// dux.log, closed by one full stop.
    #[tokio::test]
    async fn a_commit_a_hook_refuses_answers_its_reason_without_advice_and_cut_short() {
        let (tmp, app, _state) = router_with_session_and_state().await;
        let worktree = tmp.path().join("wt");
        std::fs::write(worktree.join("f.txt"), "staged\n").unwrap();
        run_git(&worktree, &["add", "f.txt"]);
        let hook = worktree.join(".git/hooks/pre-commit");
        std::fs::create_dir_all(hook.parent().unwrap()).unwrap();
        let reason = "x".repeat(dux_core::command_output::STATUS_OUTPUT_CHARS * 2);
        std::fs::write(
            &hook,
            format!(
                "#!/bin/sh\necho 'hint: run the formatter' >&2\necho 'error: lint found {reason}.' >&2\nexit 1\n"
            ),
        )
        .unwrap();
        std::fs::set_permissions(&hook, std::os::unix::fs::PermissionsExt::from_mode(0o755))
            .unwrap();

        let (status, _headers, body) = post_answer(
            &app,
            "/api/v1/sessions/s1/git/commit",
            r#"{"message":"hook fails"}"#,
        )
        .await;

        assert_eq!(status, StatusCode::INTERNAL_SERVER_ERROR, "{body}");
        let message = body["message"].as_str().unwrap();
        assert!(message.contains("lint found xxx"), "{message}");
        assert!(!message.contains("hint:"), "{message}");
        assert!(!message.contains("error:"), "{message}");
        assert!(!message.contains(".."), "{message}");
        assert!(
            message.contains("the full output is in dux.log"),
            "{message}"
        );
        assert!(
            message.chars().count() < dux_core::command_output::STATUS_OUTPUT_CHARS + 200,
            "{message}"
        );
    }

    /// The web and the terminal UI refuse an empty commit with the same sentence.
    #[tokio::test]
    async fn a_commit_with_nothing_staged_is_refused_in_the_shared_sentence() {
        let (_tmp, app, _state) = router_with_session_and_state().await;

        let (status, _headers, body) = post_answer(
            &app,
            "/api/v1/sessions/s1/git/commit",
            r#"{"message":"nothing here"}"#,
        )
        .await;

        assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY, "{body}");
        assert_eq!(
            body["message"].as_str(),
            Some(dux_core::engine::COMMIT_NOTHING_STAGED)
        );
    }

    #[tokio::test]
    async fn commit_route_follows_the_answer_scheme() {
        let (tmp, app, _state) = router_with_session_and_state().await;
        let worktree = tmp.path().join("wt");
        let uri = "/api/v1/sessions/s1/git/commit";

        for payload in [
            r#"{"message":"   "}"#.to_string(),
            serde_json::json!({ "message": "a".repeat(MAX_COMMIT_MSG_LEN + 1) }).to_string(),
        ] {
            let (status, headers, body) = post_answer(&app, uri, &payload).await;
            assert_eq!(status, StatusCode::BAD_REQUEST, "{body}");
            assert_eq!(hdr(&headers, "x-dux-reason"), Some("invalid"));
            assert_eq!(hdr(&headers, "x-dux-field"), Some("message"));
        }

        let (status, headers, body) =
            post_answer(&app, uri, r#"{"message":"nothing staged"}"#).await;
        assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY, "{body}");
        assert_eq!(hdr(&headers, "x-dux-reason"), Some("refused"));

        std::fs::write(worktree.join("f.txt"), "staged\n").unwrap();
        run_git(&worktree, &["add", "f.txt"]);
        std::fs::write(worktree.join(".git/index.lock"), "").unwrap();
        let (status, headers, body) = post_answer(&app, uri, r#"{"message":"locked"}"#).await;
        std::fs::remove_file(worktree.join(".git/index.lock")).unwrap();
        assert_eq!(status, StatusCode::CONFLICT, "{body}");
        assert_eq!(hdr(&headers, "x-dux-reason"), Some("in-the-way"));
        assert!(headers.get("retry-after").is_some(), "{body}");

        let hook = worktree.join(".git/hooks/pre-commit");
        std::fs::create_dir_all(hook.parent().unwrap()).unwrap();
        std::fs::write(
            &hook,
            "#!/bin/sh\necho 'lint check failed on f.txt' >&2\nexit 1\n",
        )
        .unwrap();
        std::fs::set_permissions(&hook, std::os::unix::fs::PermissionsExt::from_mode(0o755))
            .unwrap();
        let (status, headers, body) = post_answer(&app, uri, r#"{"message":"hook fails"}"#).await;
        assert_eq!(status, StatusCode::INTERNAL_SERVER_ERROR, "{body}");
        assert_eq!(hdr(&headers, "x-dux-reason"), Some("failed"));
        assert!(
            body["message"]
                .as_str()
                .is_some_and(|m| m.contains("lint check failed on f.txt")),
            "{body}"
        );

        // A failing hook while index.lock happens to exist (as when an agent's
        // `git status` takes the lock while the hook runs) must still answer 500
        // failed with the hook's message intact, never 409 in-the-way.
        std::fs::write(
            &hook,
            "#!/bin/sh\ntouch .git/index.lock\necho 'lint check failed on f.txt' >&2\nexit 1\n",
        )
        .unwrap();
        let (status, headers, body) =
            post_answer(&app, uri, r#"{"message":"hook fails with lock"}"#).await;
        assert!(
            worktree.join(".git/index.lock").exists(),
            "the lock file existed when git commit exited"
        );
        std::fs::remove_file(worktree.join(".git/index.lock")).unwrap();
        assert_eq!(status, StatusCode::INTERNAL_SERVER_ERROR, "{body}");
        assert_eq!(hdr(&headers, "x-dux-reason"), Some("failed"));
        assert!(headers.get("retry-after").is_none(), "{body}");
        assert!(
            body["message"]
                .as_str()
                .is_some_and(|m| m.contains("lint check failed on f.txt")),
            "{body}"
        );
    }

    #[tokio::test]
    async fn discard_refusals_carry_their_own_status_subject_and_prose() {
        let (tmp, app, state) = router_with_session_and_state().await;
        let worktree = tmp.path().join("wt");
        let uri = "/api/v1/sessions/s1/git/discard";

        // 1. "… changed since you looked" answers 409 changed with x-dux-subject: file.
        std::fs::create_dir_all(worktree.join("dir_changed")).unwrap();
        std::fs::write(worktree.join("dir_changed/a.txt"), "a\n").unwrap();
        let (status, headers, body) =
            post_answer(&app, uri, r#"{"path":"dir_changed","kind":"file"}"#).await;
        assert_eq!(status, StatusCode::CONFLICT, "{body}");
        assert_eq!(hdr(&headers, "x-dux-reason"), Some("changed"), "{body}");
        assert_eq!(hdr(&headers, "x-dux-subject"), Some("file"), "{body}");
        assert_eq!(body["error"], "changed", "{body}");
        assert!(
            body["message"]
                .as_str()
                .is_some_and(|m| m.contains("changed since you looked")),
            "{body}"
        );

        // 2. Nothing confirming a target as a folder answers 422 refused (never 409 in-the-way).
        let target = worktree.join("dir_changed");
        let check = state
            .engine
            .destructive_check(target.clone())
            .await
            .unwrap();
        let hold = state
            .engine
            .worktree_ops()
            .hold(&worktree, dux_core::worktree_ops::WorktreeOpKind::GitChange)
            .unwrap();
        let turn = dux_core::changes_lane::ticket(&worktree).wait();
        let err = run_git_with_clearance(
            "discard the file's changes",
            &worktree,
            hold,
            turn,
            move |refused| {
                clear_discard_target(&check, None, &target, refused)?;
                Ok(())
            },
        )
        .await
        .expect_err("unconfirmed folder must be refused");
        let resp = err.into_response();
        assert_eq!(resp.status(), StatusCode::UNPROCESSABLE_ENTITY);
        assert_eq!(hdr(resp.headers(), "x-dux-reason"), Some("refused"));

        // 3. A path resolving outside the worktree is 422 refused with a full sentence,
        // the path as a chip, no quotes, and never wrapped inside another sentence.
        let outside = tmp.path().join("outside");
        std::fs::create_dir_all(&outside).unwrap();
        std::fs::write(outside.join("secret.txt"), "secret\n").unwrap();
        std::os::unix::fs::symlink(&outside, worktree.join("escape_dir")).unwrap();
        let wt_clone = worktree.clone();
        let hold = state
            .engine
            .worktree_ops()
            .hold(&worktree, dux_core::worktree_ops::WorktreeOpKind::GitChange)
            .unwrap();
        let turn = dux_core::changes_lane::ticket(&worktree).wait();
        let err = super::run_git(
            "discard the file's changes",
            &worktree,
            hold,
            turn,
            move || {
                dux_core::git::discard_confirmed(
                    &wt_clone,
                    "escape_dir/secret.txt",
                    dux_core::git::FileTracking::Untracked,
                    Some(dux_core::git::ConfirmedEntry::File),
                    || Err(dux_core::destructive::Refused("unused".into())),
                )
            },
        )
        .await
        .expect_err("path resolving outside must be refused");
        let resp = err.into_response();
        assert_eq!(resp.status(), StatusCode::UNPROCESSABLE_ENTITY);
        assert_eq!(hdr(resp.headers(), "x-dux-reason"), Some("refused"));
        let bytes = axum::body::to_bytes(resp.into_body(), usize::MAX)
            .await
            .unwrap();
        let body: serde_json::Value = serde_json::from_slice(&bytes).unwrap();
        let msg = body["message"].as_str().unwrap();
        assert!(
            msg.chars().next().is_some_and(char::is_uppercase) && msg.ends_with('.'),
            "expected full sentence: {body}"
        );
        assert!(!msg.contains('"'), "must not quote path: {body}");
        assert!(
            !msg.contains("refusing to delete") && !msg.contains("Fix the error"),
            "must not embed a raw error inside another sentence: {body}"
        );
        assert!(
            body["segments"]
                .as_array()
                .is_some_and(|segs| segs.iter().any(|s| s["name"] == "escape_dir/secret.txt")),
            "expected path chip in {body}"
        );
        assert!(outside.join("secret.txt").exists());
    }
}
