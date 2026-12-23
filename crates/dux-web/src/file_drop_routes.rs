//! The upload half of dropping a file onto a terminal or agent pane. The route saves
//! bytes and never writes to a terminal, because writing is gated on holding input
//! (`PtySizeOwners::may_write`) and a handler that pasted the path itself would walk
//! past that gate; the browser pastes the returned path over its own gated socket.
//!
//! The ownership check here is a courtesy that turns "saved and then silently not
//! pasted" into a clear refusal, not the protection. `conn` carries the terminal
//! socket's connection id, which is what input ownership is recorded against;
//! `X-Connection-Id` names the events socket.
//!
//! An agent pane gets the agent's upload directory (`ui.upload_directory`, with a
//! self-ignoring `.gitignore`); a terminal pane gets the live shell's directory; an
//! editor-tree drop gets the directory dropped on, or a terminal's pinned spawn
//! directory. One size limit, `[server] file_drop_max_bytes`, sits on the layer below,
//! and a drop refreshes the changed files only when it landed inside the owning
//! agent's worktree.

use axum::Router;
use axum::body::Bytes;
use axum::extract::{FromRequestParts, Request, State};
use axum::response::{IntoResponse, Response};
use axum::routing::post;
use dux_core::answer::{Reason, Subject};
use dux_core::engine::RowChange;
use dux_core::file_drop::{DropDirError, DropNameError, DropSaveError, TreeDirError};
use dux_core::prose::Prose;
use serde::{Deserialize, Serialize};

use crate::answer::{Answer, from_io_at, task_failed};
use crate::rest_common::{
    DuxQuery, HoldPathsError, RouteRejection, acquire_path_holds, id_within_bound,
};
use crate::server::{AppState, InputHolder};

/// Query parameters of a file-drop upload; the bytes are the raw request body, one file
/// per request, which is what the paste rule wants (a path is one attachment only as one token).
#[derive(Deserialize)]
struct DropQuery {
    /// The PTY the pane is attached to, as the pane addresses it: a terminal id, a tab
    /// id, or the bare agent id a client uses for the slot tab; the engine resolves all.
    pty: String,
    /// The dropped filename, as the browser reported it. Validated, not rewritten.
    filename: String,
    /// The terminal socket's connection id, not the events-socket id in
    /// `X-Connection-Id`; optional, since a browser without its first frame skips the check.
    conn: Option<u64>,
    /// Present means an editor-tree drop, and the value is the root-relative directory
    /// (`""` for the root); absent means an agent or terminal pane. One parameter carries
    /// either intent because only the destination differs.
    dir: Option<String>,
}

/// Where a dropped file ended up.
#[derive(Serialize)]
struct SavedDropBody {
    /// The absolute path, which is what the browser pastes.
    path: String,
    /// The name it was saved under. Differs from `requested_name` when an
    /// agent's upload folder slugified it or a collision forced a suffix.
    saved_name: String,
    /// The name as dropped, so the browser can report the pair rather than a
    /// count when they differ.
    requested_name: String,
    /// The absolute directory it landed in.
    folder: String,
    /// The directory shortened with `~` for the toast; shortened here because this is
    /// the machine whose home directory it is.
    folder_label: String,
    /// True when the saved name differs from the dropped one.
    renamed: bool,
}

/// The file-drop route, with its concurrency limit attached. It takes `state` rather than
/// being state-generic because the permit layer needs the shared semaphore.
pub fn routes(state: &AppState) -> Router<AppState> {
    Router::new().route(
        "/api/v1/file-drop",
        post(upload_dropped_file)
            // Outermost is the point: the permit is held for the whole body read, so a
            // request past the concurrency limit has spent no memory on its body yet.
            .layer(axum::middleware::from_fn_with_state(
                state.clone(),
                hold_a_file_drop_permit,
            )),
    )
}

/// How long a drop waits for a free upload slot before it is refused. The permit is
/// held across the whole body read and a client may trickle its body, so the wait is
/// bounded; the value is a tradeoff, not a measurement.
const PERMIT_WAIT: std::time::Duration = std::time::Duration::from_secs(30);

/// Hold one file-drop permit for the whole request, body included; the named binding keeps
/// it alive. An expired wait answers `503 at-capacity` with `Retry-After` and reads nothing.
async fn hold_a_file_drop_permit(
    State(state): State<AppState>,
    req: axum::extract::Request,
    next: axum::middleware::Next,
) -> Response {
    let permit = tokio::time::timeout(
        PERMIT_WAIT,
        std::sync::Arc::clone(&state.file_drop_semaphore).acquire_owned(),
    )
    .await;
    let Ok(_permit) = permit else {
        dux_core::logger::warn(
            "[server] /api/v1/file-drop refused: no upload slot came free within \
             the wait (file_drop_max_concurrency)",
        );
        return Answer::new(
            Reason::AtCapacity,
            "the server is already handling as many dropped files as it allows at once. \
             Try the drop again shortly.",
        )
        .retry_after(2)
        .into_response();
    };
    next.run(req).await
}

/// The `404 unknown/terminal` answer for a pane id nothing answers to, char-truncated so
/// a refusal about a live pane is distinguishable from one about a missing agent.
fn unknown_pane(pane_id: &str) -> Answer {
    const SHOWN: usize = 64;
    let mut shown: String = pane_id.chars().take(SHOWN).collect();
    if pane_id.chars().nth(SHOWN).is_some() {
        shown.push('…');
    }
    // Lower-case and clause-shaped because the browser places it after
    // "Could not save <file>: ".
    Answer::prose(
        Reason::Unknown,
        Prose::new()
            .text("nothing on this server answers to ")
            .name(shown)
            .text(
                ", so there was nowhere to put the file. The pane may have been closed or \
                 detached since the page loaded; reload and try the file again.",
            ),
    )
    .subject(Subject::Terminal)
}

/// The pty a drop is for, resolved from the pane's id, or the refusal that answers before
/// the body is kept: file drop switched off, an unknown id, or a terminal another device drives.
async fn drop_pty(state: &AppState, query: &DropQuery) -> Result<String, RouteRejection> {
    if state.file_drop_max_bytes == 0 {
        return Err(Answer::prose(
            Reason::Refused,
            Prose::new()
                .text("file drop is switched off on this server. Set ")
                .name("[server] file_drop_max_bytes")
                .text(" in ")
                .name("config.toml")
                .text(" to a size in bytes and restart to turn it back on."),
        )
        .into_response()
        .into());
    }
    if !id_within_bound(&query.pty) {
        return Err(unknown_pane(&query.pty).into_response().into());
    }

    // Canonicalized once, before anything is asked about it: a pane addresses its PTY by
    // whichever id its surface holds, so resolving here keeps the courtesy check on the
    // real pty key rather than a placeholder that would find nothing and pass.
    let pty = match state.engine.pty_key_for_pane_id(query.pty.clone()).await {
        Ok(Some(pty)) => pty,
        Ok(None) => return Err(unknown_pane(&query.pty).into_response().into()),
        Err(unanswered) => return Err(unanswered.into_response().into()),
    };

    admit_drop(state, &pty, query).await?;
    Ok(pty)
}

/// The courtesy check: the websocket enforces input authority, so this only tells a viewer
/// who cannot paste before the file is written; a tree drop is skipped, since it pastes
/// nothing. Asked before the body and again after it, because a takeover can happen mid-upload.
fn held_elsewhere(state: &AppState, pty: &str, query: &DropQuery) -> Option<Response> {
    if query.dir.is_some() {
        return None;
    }
    let holder = state.input_held_elsewhere(pty, query.conn?)?;
    let answer = match holder {
        InputHolder::Named(device) => Answer::prose(
            Reason::Driven,
            Prose::new()
                .text("this terminal is being driven from ")
                .name(device)
                .text(
                    " right now, so the path could not be pasted. Take over input and drop the \
                     file again.",
                ),
        ),
        InputHolder::Unnamed => Answer::new(
            Reason::Driven,
            "another device is driving this terminal, so the path could not be pasted. \
             Take over input and drop the file again.",
        ),
    };
    Some(answer.into_response())
}

/// Lowercase the opening character so a standalone refusal reads as a clause after
/// `"Could not save <file>: "`.
fn lowercase_lead(text: &str) -> String {
    let mut chars = text.chars();
    match chars.next() {
        Some(first) => first.to_lowercase().chain(chars).collect(),
        None => String::new(),
    }
}

/// [`lowercase_lead`] for a sentence with names, which stay chips.
fn lowercase_lead_prose(prose: &dux_core::prose::Prose) -> dux_core::prose::Prose {
    let mut segments = prose.segments().to_vec();
    if let Some(dux_core::prose::ProseSegment::Text(first)) = segments.first_mut() {
        *first = lowercase_lead(first);
    }
    dux_core::prose::Prose::from_segments(segments)
}

fn drop_hold_refusal_answer(refused: &dux_core::worktree_ops::HoldRefused, what: &str) -> Answer {
    let text = refused.sentence(what);
    match text.prose() {
        Some(prose) => {
            let mut segments = prose.segments().to_vec();
            if let Some(dux_core::prose::ProseSegment::Text(first)) = segments.first_mut() {
                *first = lowercase_lead(first);
            }
            Answer::prose(Reason::InTheWay, Prose::from_segments(segments))
        }
        None => Answer::new(Reason::InTheWay, lowercase_lead(text.message())),
    }
}

/// The refusal for a drop that may not land: `held_elsewhere`'s, then the engine's while
/// another device drives the row; and the folders the saved file must not land in.
async fn admit_drop(
    state: &AppState,
    pty: &str,
    query: &DropQuery,
) -> Result<dux_core::engine::DrivenFolders, RouteRejection> {
    if let Some(refusal) = held_elsewhere(state, pty, query) {
        return Err(refusal.into());
    }
    match state
        .engine
        .admit_write(RowChange::Pty(pty.to_string()))
        .await
    {
        Ok(folders) => Ok(folders),
        Err(refusal) => {
            crate::row_asker::RowAsker::current()
                .amend_refusal(|prose| lowercase_lead_prose(&prose));
            Err(refusal)
        }
    }
}

/// Small fixed drain cap when file drop is switched off (`file_drop_max_bytes == 0`):
/// keeps tiny refused uploads from tearing down the connection without draining up to 100 MiB.
const SWITCHED_OFF_DRAIN_BYTES: usize = 8 * 1024;

/// Maximum bytes discarded from a refused drop: `file_drop_max_bytes`, or
/// [`SWITCHED_OFF_DRAIN_BYTES`] when `0` switches file drop off.
fn drain_limit(max_bytes: usize) -> usize {
    match max_bytes {
        0 => SWITCHED_OFF_DRAIN_BYTES,
        configured => configured,
    }
}

fn declared_exceeds(body: &axum::body::Body, content_length: Option<usize>, limit: usize) -> bool {
    use axum::body::HttpBody;

    content_length.is_some_and(|len| len > limit)
        || usize::try_from(body.size_hint().lower()).is_ok_and(|len| len > limit)
}

/// Read and discard what is left of a refused drop's body, bounded by `limit` bytes and
/// `PERMIT_WAIT`, because answering with it unread closes the connection under the upload.
async fn drain_body(body: axum::body::Body, content_length: Option<usize>, limit: usize) {
    use futures_util::StreamExt;

    if declared_exceeds(&body, content_length, limit) {
        return;
    }
    let _ = tokio::time::timeout(PERMIT_WAIT, async {
        let mut seen = 0usize;
        let mut stream = body.into_data_stream();
        while let Some(Ok(chunk)) = stream.next().await {
            seen = seen.saturating_add(chunk.len());
            if seen > limit {
                return;
            }
        }
    })
    .await;
}

enum ReadDropBodyError {
    TooLarge,
    Incomplete(String),
}

/// Buffer up to `max_bytes`, refusing an oversize declared length at once with nothing
/// read and stopping as soon as streamed bytes exceed `max_bytes`.
async fn read_drop_body(
    body: axum::body::Body,
    content_length: Option<usize>,
    max_bytes: usize,
) -> Result<Bytes, ReadDropBodyError> {
    use futures_util::StreamExt;

    if declared_exceeds(&body, content_length, max_bytes) {
        return Err(ReadDropBodyError::TooLarge);
    }

    let mut buf = Vec::new();
    let mut stream = body.into_data_stream();
    while let Some(chunk) = stream.next().await {
        let chunk = match chunk {
            Ok(chunk) => chunk,
            Err(err) => return Err(ReadDropBodyError::Incomplete(err.to_string())),
        };
        if buf.len().saturating_add(chunk.len()) > max_bytes {
            return Err(ReadDropBodyError::TooLarge);
        }
        buf.extend_from_slice(&chunk);
    }
    Ok(Bytes::from(buf))
}

/// The answer to a body that could not be read: the limit is reworded to name the setting,
/// and any other failure is a body that did not arrive in full.
fn body_refusal(err: &ReadDropBodyError, max_bytes: usize) -> Response {
    match err {
        ReadDropBodyError::TooLarge => Answer::prose(
            Reason::TooLarge,
            Prose::new()
                .text(format!(
                    "that file is over the {max_bytes} byte limit for a dropped file. \
                     Nothing was written. Raise "
                ))
                .name("[server] file_drop_max_bytes")
                .text(" in ")
                .name("config.toml")
                .text(" and restart to allow bigger files."),
        )
        .into_response(),
        ReadDropBodyError::Incomplete(why) => {
            dux_core::logger::warn(&format!(
                "[server] /api/v1/file-drop: the request body could not be read: {why}"
            ));
            Answer::new(
                Reason::Invalid,
                "the file did not arrive in full, so nothing was written. Try the drop again.",
            )
            .into_response()
        }
    }
}

enum DropBlockingError {
    Dir(DropDirError),
    Driven(dux_core::engine::RowDriven),
    Held(dux_core::worktree_ops::HoldRefused),
    Save(DropSaveError),
}

fn drop_dir_error_answer(err: &DropDirError, dir_field: Option<&str>) -> Answer {
    match err {
        DropDirError::Io { folder, err } => {
            let folder_label = folder.as_deref().map(dux_core::home_path::shorten_home);
            from_io_at(
                err,
                Subject::Folder,
                "open the destination folder",
                folder_label.as_deref(),
                dir_field,
            )
        }
        DropDirError::Create { folder, err } => {
            let folder_label = Some(dux_core::home_path::shorten_home(folder));
            from_io_at(
                err,
                Subject::Folder,
                "create the destination folder",
                folder_label.as_deref(),
                dir_field,
            )
        }
        DropDirError::Unreportable(why) => Answer::new(
            Reason::Refused,
            format!(
                "the file was not saved because {why}, so the path could not be sent to the \
                 terminal. Move to another folder and try again."
            ),
        ),
        DropDirError::UploadPathBlocked { component } => Answer::prose(
            Reason::Invalid,
            Prose::new()
                .text("the upload folder could not be created because ")
                .name(component)
                .text(" is a symlink, or a file rather than a folder. Remove it, or point ")
                .name("[ui] upload_directory")
                .text(" somewhere else."),
        ),
        DropDirError::TreeDirRefused(TreeDirError::Traversal) => Answer::new(
            Reason::Invalid,
            "that folder is not inside the worktree, so nothing was saved. Drop the file on a \
             folder inside the worktree.",
        )
        .field("dir"),
        DropDirError::TreeDirRefused(TreeDirError::GitDirectory) => Answer::new(
            Reason::Invalid,
            "dux will not save a file inside the git directory, so nothing was saved. Choose \
             another folder and try again.",
        )
        .field("dir"),
        DropDirError::TreePathBlocked { component } => Answer::prose(
            Reason::Invalid,
            Prose::new()
                .text("the file was not saved because ")
                .name(component)
                .text(" is a symlink, or a file rather than a folder. Drop the file on a folder instead."),
        )
        .field("dir"),
        DropDirError::TreeDirMissing { component } => Answer::prose(
            Reason::Unknown,
            Prose::new()
                .text("the folder ")
                .name(component)
                .text(
                    " is not there any more, so nothing was saved. Refresh the file explorer \
                     and drop it again.",
                ),
        )
        .subject(Subject::Folder),
        DropDirError::TreeDirVanished => Answer::new(
            Reason::Unknown,
            "that folder was removed while the file was being saved, so nothing was saved. \
             Refresh the file explorer and drop it again.",
        )
        .subject(Subject::Folder),
        DropDirError::ForeignMountNamespace => Answer::new(
            Reason::Refused,
            "that terminal runs in a different mount namespace, so dux cannot name the folder \
             in a way the terminal would understand. Drop the file into a folder the terminal \
             shares instead.",
        ),
        DropDirError::ForegroundGroupUnreadable => Answer::new(
            Reason::Refused,
            "the program running in that terminal has exited and dux could not tell where its \
             replacement is, so nothing was saved. Try the drop again.",
        ),
    }
}

fn drop_save_error_answer(err: &DropSaveError, filename: &str) -> Answer {
    match err {
        DropSaveError::Name(name_err) => {
            let answer = match name_err {
                DropNameError::Empty => Answer::new(
                    Reason::Invalid,
                    "the dropped file has no name, so nothing was saved. Give it a name and try again.",
                ),
                DropNameError::DotSegment => Answer::prose(
                    Reason::Invalid,
                    Prose::new().name(".").text(" and ").name("..").text(
                        " are not file names, so nothing was saved. Rename the file and try again.",
                    ),
                ),
                DropNameError::Separator => Answer::new(
                    Reason::Invalid,
                    "a file name cannot contain a path separator, so nothing was saved. Rename the file and try again.",
                ),
                DropNameError::NullByte => Answer::new(
                    Reason::Invalid,
                    "the file name contains a null byte, so nothing was saved. Rename the file and try again.",
                ),
                DropNameError::Control => Answer::new(
                    Reason::Invalid,
                    "the file name contains a control character, so nothing was saved. Rename the file and try again.",
                ),
                DropNameError::TooLong { limit } => Answer::new(
                    Reason::Invalid,
                    format!(
                        "the file name is longer than this filesystem allows ({limit} bytes), \
                         so nothing was saved. Shorten the name and try again."
                    ),
                ),
            };
            answer.field("filename")
        }
        DropSaveError::Symlink { name } => {
            let answer = if name == filename {
                Answer::new(
                    Reason::Invalid,
                    "a symlink with that name is already there, and dux will not write through \
                     it. Remove the link or rename the file and try again.",
                )
            } else {
                Answer::prose(
                    Reason::Invalid,
                    Prose::new().text("a symlink named ").name(name).text(
                        " is already there, and dux will not write through it. Remove the link or \
                         rename the file and try again.",
                    ),
                )
            };
            answer.field("filename")
        }
        DropSaveError::NoUsableName => Answer::new(
            Reason::Refused,
            "dux could not find a free name for this file in that folder, so nothing was saved. \
             Rename the file or clear old files there, then try again.",
        ),
        DropSaveError::Io(io_err) => from_io_at(
            io_err,
            Subject::File,
            "write the file",
            None,
            Some("filename"),
        ),
    }
}

fn unsaved_drop_response(
    err: &DropBlockingError,
    dir_field: Option<&str>,
    filename: &str,
) -> Response {
    match err {
        DropBlockingError::Dir(err) => drop_dir_error_answer(err, dir_field).into_response(),
        DropBlockingError::Driven(driven) => {
            crate::row_asker::driven_prose_refusal(&lowercase_lead_prose(&driven.prose()))
                .into_response()
        }
        DropBlockingError::Held(refused) => {
            drop_hold_refusal_answer(refused, "save the dropped file").into_response()
        }
        DropBlockingError::Save(err) => drop_save_error_answer(err, filename).into_response(),
    }
}

async fn receive_drop_upload(
    state: &AppState,
    request: Request,
) -> Result<(DropQuery, String, Bytes), RouteRejection> {
    let (mut parts, body) = request.into_parts();
    let content_length = parts
        .headers
        .get(axum::http::header::CONTENT_LENGTH)
        .and_then(|v| v.to_str().ok())
        .and_then(|v| v.parse::<usize>().ok());
    let limit = drain_limit(state.file_drop_max_bytes);
    let DuxQuery(query) = match DuxQuery::<DropQuery>::from_request_parts(&mut parts, state).await {
        Ok(query) => query,
        Err(refusal) => {
            drain_body(body, content_length, limit).await;
            return Err(refusal.into_response().into());
        }
    };
    let pty = match drop_pty(state, &query).await {
        Ok(pty) => pty,
        Err(refusal) => {
            drain_body(body, content_length, limit).await;
            return Err(refusal);
        }
    };
    let bytes = read_drop_body(body, content_length, state.file_drop_max_bytes)
        .await
        .map_err(|err| RouteRejection::from(body_refusal(&err, state.file_drop_max_bytes)))?;
    Ok((query, pty, bytes))
}

/// Takes the raw request so query and `drop_pty` refusals drain the unread body (within
/// limits) before answering, while oversize bodies stop at once; ownership is re-checked after.
async fn upload_dropped_file(State(state): State<AppState>, request: Request) -> Response {
    let (query, pty, bytes) = match receive_drop_upload(&state, request).await {
        Ok(received) => received,
        Err(refusal) => return refusal.into_response(),
    };
    let driven_folders = match admit_drop(&state, &pty, &query).await {
        Ok(folders) => folders,
        Err(refusal) => return refusal.into_response(),
    };

    let destination = match query.dir.clone() {
        Some(dir) => {
            state
                .engine
                .file_drop_tree_destination(pty.clone(), dir)
                .await
        }
        None => state.engine.file_drop_destination(pty.clone()).await,
    };
    let destination = match destination {
        Ok(Ok(Some(destination))) => destination,
        Ok(Ok(None)) => return unknown_pane(&query.pty).into_response(),
        Ok(Err(refusal)) => {
            return Answer::prose(Reason::Refused, lowercase_lead_prose(&refusal)).into_response();
        }
        Err(unanswered) => return unanswered.into_response(),
    };

    // Which agent, if any, wants to hear that its files changed. Asked before the write
    // so the containment check runs inside the same blocking task as the write.
    let refresh_target = match state.engine.file_drop_refresh_target(pty.clone()).await {
        Ok(refresh_target) => refresh_target,
        Err(unanswered) => return unanswered.into_response(),
    };
    let worktree = refresh_target.as_ref().map(|(_, w)| w.clone());
    // A drop into an agent's worktree holds it while it writes, so a removal waits for it
    // and a begun removal refuses the drop instead of creating the upload directory.
    let hold = match &worktree {
        // Who drives was asked just above, once the body was in.
        Some(worktree) => match acquire_path_holds(
            &state,
            vec![worktree.clone()],
            dux_core::worktree_ops::WorktreeOpKind::Upload,
        )
        .await
        {
            Ok(mut holds) => Some(holds.swap_remove(0)),
            Err(HoldPathsError::Refused(refused)) => {
                return drop_hold_refusal_answer(&refused, "save the dropped file").into_response();
            }
            Err(HoldPathsError::TaskFailed(e)) => {
                return task_failed("hold the folder", &e).into_response();
            }
        },
        None => None,
    };

    let filename = query.filename.clone();
    let ops = state.engine.worktree_ops().clone();
    // Everything from here is filesystem work: pinning the directory (a /proc read, or a
    // kernel query on macOS) and writing the file, off the async reactor.
    let saved = tokio::task::spawn_blocking(move || {
        let _hold = hold;
        // A destination that cannot be used is a refusal in its own words: a path that
        // could not be sent, or a process dux cannot read, is not "could not write".
        let dir = destination.open().map_err(DropBlockingError::Dir)?;
        // Judged by where it lands: a shell can stand inside the folder of an
        // agent another device drives.
        if let Some(driven) = driven_folders.refusal_inside(dir.path()) {
            return Err(DropBlockingError::Driven(driven.clone()));
        }
        // Hold the folder the file actually lands in too, whatever pane it came from: a
        // shell can stand inside an agent's worktree that is being removed.
        let _target_hold = ops
            .hold(dir.path(), dux_core::worktree_ops::WorktreeOpKind::Upload)
            .map_err(DropBlockingError::Held)?;
        let stamp = chrono::Utc::now().format("%Y%m%d-%H%M%S").to_string();
        let saved =
            dux_core::file_drop::save_drop(&dir, &filename, destination.naming(), &bytes, &stamp)
                .map_err(DropBlockingError::Save)?;
        // On the final path, once it exists, with the worktree and the saved path both
        // resolved: a sibling whose path merely starts with the worktree's is not inside it.
        let inside = worktree
            .as_deref()
            .is_some_and(|w| dux_core::file_drop::saved_file_is_within(w, &saved.path));
        Ok::<_, DropBlockingError>((saved, dir.path().to_path_buf(), inside))
    })
    .await;

    match saved {
        Ok(Ok((saved, folder, inside_worktree))) => {
            // dux has no file watcher, so without this a file written outside the git
            // routes stays invisible in the Changes pane until the next poll. A drop that
            // landed outside the worktree changes nothing git watches, so it says nothing.
            if inside_worktree && let Some((session_id, worktree)) = refresh_target {
                crate::git_routes::refresh_changed_files_now(&state, session_id, &worktree);
            }
            let body = SavedDropBody {
                path: saved.path.to_string_lossy().into_owned(),
                saved_name: saved.saved_name,
                requested_name: query.filename,
                folder: folder.to_string_lossy().into_owned(),
                folder_label: dux_core::home_path::shorten_home(&folder),
                renamed: saved.renamed,
            };
            axum::Json(body).into_response()
        }
        Ok(Err(e)) => unsaved_drop_response(&e, query.dir.as_ref().map(|_| "dir"), &query.filename),
        Err(e) => task_failed("save the dropped file", &e).into_response(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use axum::body::to_bytes;
    use axum::http::{Request, StatusCode};
    use dux_core::config::ProjectConfig;
    use dux_core::storage::SessionStore;
    use tower::ServiceExt;

    fn sample_session(id: &str, worktree: &str) -> dux_core::model::AgentSession {
        let n = chrono::Utc::now();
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

    /// A real router with agent "s1" pointed at a fresh worktree, and file drop
    /// configured with the given limits.
    fn router_with_limits(
        max_bytes: usize,
        max_concurrency: u32,
    ) -> (
        dux_core::test_scratch::ScratchDir,
        std::path::PathBuf,
        axum::Router,
    ) {
        router_with(max_bytes, max_concurrency, None)
    }

    /// The same router with `ui.upload_directory` written into the config the
    /// engine boots from, so a test can prove the setting reaches the drop.
    fn router_with_upload_directory(
        directory: &str,
    ) -> (
        dux_core::test_scratch::ScratchDir,
        std::path::PathBuf,
        axum::Router,
    ) {
        router_with(1024 * 1024, 4, Some(directory))
    }

    fn router_with(
        max_bytes: usize,
        max_concurrency: u32,
        upload_directory: Option<&str>,
    ) -> (
        dux_core::test_scratch::ScratchDir,
        std::path::PathBuf,
        axum::Router,
    ) {
        let tmp = dux_core::test_scratch::ScratchDir::new();
        let root = tmp.path().to_path_buf();
        let wt = root.join("wt");
        std::fs::create_dir_all(&wt).unwrap();
        if let Some(directory) = upload_directory {
            std::fs::write(
                root.join("config.toml"),
                format!("[ui]\nupload_directory = \"{directory}\"\n"),
            )
            .unwrap();
        }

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
        }
        let engine = crate::test_support::bootstrap_test_engine(&paths).unwrap();
        let handle = crate::test_support::spawn_test_engine(engine, &tmp);
        let app = crate::server::build_app(
            handle,
            Router::<AppState>::new(),
            crate::server::RouterParams::plain_http()
                .with_file_drop_limits(max_bytes, max_concurrency),
        );
        (tmp, wt, app)
    }

    fn router() -> (
        dux_core::test_scratch::ScratchDir,
        std::path::PathBuf,
        axum::Router,
    ) {
        router_with_limits(1024 * 1024, 4)
    }

    fn drop_req(query: &str, body: Vec<u8>) -> Request<axum::body::Body> {
        Request::builder()
            .method("POST")
            .uri(format!("/api/v1/file-drop?{query}"))
            .body(axum::body::Body::from(body))
            .unwrap()
    }

    fn header<'a>(resp: &'a axum::response::Response, name: &str) -> Option<&'a str> {
        resp.headers().get(name).and_then(|v| v.to_str().ok())
    }

    async fn body_text(resp: axum::response::Response) -> String {
        String::from_utf8_lossy(&to_bytes(resp.into_body(), 1 << 20).await.unwrap()).into_owned()
    }

    async fn body_json(resp: axum::response::Response) -> serde_json::Value {
        let text = body_text(resp).await;
        serde_json::from_str(&text).unwrap_or_else(|e| panic!("expected JSON body ({e}): {text:?}"))
    }

    /// A workspace with agent `s1` at `<root>/wt`, project `p1` at `<root>`, and
    /// a live engine, plus the `AppState` the router is actually serving so a
    /// test can read the two refresh observers (the changed-files cache's
    /// invalidation generation and the engine handle's refresh tally).
    struct DropWorld {
        _tmp: dux_core::test_scratch::ScratchDir,
        root: std::path::PathBuf,
        wt: std::path::PathBuf,
        handle: crate::engine_actor::EngineHandle,
        app: axum::Router,
        state: AppState,
    }

    impl DropWorld {
        /// Both halves of "the changed files were refreshed": the cache
        /// generation, and the worktrees the engine was asked to recompute.
        fn refreshes(&self) -> (u64, Vec<String>) {
            (
                self.state.changes.invalidation_generation("s1"),
                self.state.engine.refresh_requests(),
            )
        }

        async fn create_terminal(&self, path: &str) -> String {
            let created = self
                .app
                .clone()
                .oneshot(
                    Request::builder()
                        .method("POST")
                        .uri(path)
                        .body(axum::body::Body::empty())
                        .unwrap(),
                )
                .await
                .unwrap();
            assert_eq!(created.status(), StatusCode::CREATED, "creating {path}");
            let created: serde_json::Value =
                serde_json::from_str(&body_text(created).await).unwrap();
            created["terminal_id"].as_str().unwrap().to_string()
        }

        /// Type a `cd` into the terminal and wait until the shell has actually
        /// arrived, by watching the directory dux would drop into. Watching the
        /// state under test is deterministic in a way a fixed sleep is not.
        async fn cd(&self, terminal_id: &str, dir: &std::path::Path) {
            self.handle.write_pty(
                terminal_id.to_string(),
                format!("cd '{}'\n", dir.display()).into_bytes(),
            );
            let want = std::fs::canonicalize(dir).unwrap();
            for _ in 0..300 {
                if let Ok(Ok(Some(dest))) = self
                    .handle
                    .file_drop_destination(terminal_id.to_string())
                    .await
                    && let Ok(pinned) = dest.open()
                    && std::fs::canonicalize(pinned.path()).ok() == Some(want.clone())
                {
                    return;
                }
                tokio::time::sleep(std::time::Duration::from_millis(10)).await;
            }
            panic!("the shell never reported {}", dir.display());
        }

        async fn drop_on(&self, pty: &str, filename: &str) -> axum::response::Response {
            self.app
                .clone()
                .oneshot(drop_req(
                    &format!("pty={pty}&filename={filename}"),
                    b"png".to_vec(),
                ))
                .await
                .unwrap()
        }
    }

    async fn drop_world() -> DropWorld {
        let tmp = dux_core::test_scratch::ScratchDir::new();
        let root = tmp.path().to_path_buf();
        let wt = root.join("wt");
        std::fs::create_dir_all(&wt).unwrap();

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
        }
        let mut engine = crate::test_support::bootstrap_test_engine(&paths).unwrap();
        // A plain, always-present shell, so the test does not depend on whatever
        // the machine's own terminal setting happens to be.
        engine.config.terminal.command = "/bin/sh".to_string();
        engine.config.terminal.args = vec![];
        let handle = crate::test_support::spawn_test_engine(engine, &tmp);

        // The router owns its state, so a probe route hands a clone back out.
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
        let app = crate::server::build_app(
            handle.clone(),
            probe,
            crate::server::RouterParams::plain_http(),
        );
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
        let state = slot.lock().unwrap().take().unwrap();

        DropWorld {
            _tmp: tmp,
            root,
            wt,
            handle,
            app,
            state,
        }
    }

    /// A drop into an agent whose worktree is being removed is refused before
    /// anything is written: the upload directory would otherwise be created
    /// inside a folder that is going, or bring it back once it had gone.
    #[tokio::test]
    async fn a_drop_on_an_agent_whose_worktree_is_being_removed_is_refused() {
        let world = drop_world().await;
        let _removal = world.handle.worktree_ops().announce_removal(&world.wt);
        let resp = world.drop_on("s1-slot", "shot.png").await;
        assert_eq!(resp.status(), StatusCode::CONFLICT);
        assert_eq!(
            header(&resp, dux_core::answer::REASON_HEADER),
            Some("in-the-way")
        );
        let body = body_json(resp).await;
        assert_eq!(body["error"], "in-the-way");
        assert!(
            body["message"]
                .as_str()
                .unwrap()
                .contains("removing the worktree")
        );
        assert!(!world.wt.join(".dux").exists(), "nothing may be written");
    }

    #[tokio::test]
    async fn dropping_on_an_agent_refreshes_that_agent_s_changed_files() {
        // The gap this closes: without it a dropped screenshot is invisible in
        // the Changes pane until the next poll, up to ten seconds later.
        let world = drop_world().await;
        let (generation, refreshes) = world.refreshes();
        assert!(refreshes.is_empty(), "nothing has refreshed yet");

        let resp = world.drop_on("s1-slot", "shot.png").await;
        assert_eq!(resp.status(), StatusCode::OK);

        let (generation_after, refreshes) = world.refreshes();
        assert!(
            generation_after > generation,
            "the REST changed-files cache must be invalidated, or the next GET \
             serves the pre-drop answer"
        );
        assert_eq!(
            refreshes.len(),
            1,
            "the engine must be asked to recompute exactly once, got {refreshes:?}"
        );
        assert_eq!(
            std::fs::canonicalize(&refreshes[0]).unwrap(),
            std::fs::canonicalize(&world.wt).unwrap(),
            "the refresh must name the agent's own worktree"
        );
    }

    #[tokio::test]
    async fn dropping_on_the_agent_s_own_terminal_inside_the_worktree_refreshes_the_agent() {
        // A companion terminal of an agent, sitting in that agent's worktree: the
        // file lands where git can see it, so the pane has to hear about it.
        let world = drop_world().await;
        let terminal = world.create_terminal("/api/v1/sessions/s1/terminals").await;
        let deep = world.wt.join("deep");
        std::fs::create_dir_all(&deep).unwrap();
        world.cd(&terminal, &deep).await;
        let (generation, _) = world.refreshes();

        let resp = world.drop_on(&terminal, "shot.png").await;
        assert_eq!(resp.status(), StatusCode::OK);

        let (generation_after, refreshes) = world.refreshes();
        assert!(
            generation_after > generation,
            "the cache must be invalidated"
        );
        assert_eq!(refreshes.len(), 1, "got {refreshes:?}");
        assert_eq!(
            std::fs::canonicalize(&refreshes[0]).unwrap(),
            std::fs::canonicalize(&world.wt).unwrap(),
        );
    }

    #[tokio::test]
    async fn an_agent_drop_is_reported_under_its_slugified_name() {
        // Quotes in a pasted path are what agent CLIs misread, so the upload
        // folder saves the slug and says so through the rename pair.
        let world = drop_world().await;
        let resp = world.drop_on("s1-slot", "it%27s%20%22final%22.txt").await;
        assert_eq!(resp.status(), StatusCode::OK);
        let body: serde_json::Value = serde_json::from_str(&body_text(resp).await).unwrap();
        assert_eq!(body["requested_name"], "it's \"final\".txt");
        assert_eq!(body["saved_name"], "it-s-final.txt");
        assert_eq!(body["renamed"], true);
        assert!(
            body["path"].as_str().unwrap().ends_with("/it-s-final.txt"),
            "the pasted path must carry the slug: {body}"
        );
    }

    #[tokio::test]
    async fn a_terminal_drop_keeps_its_exact_name() {
        // A terminal's folder is where the user keeps the file, so its name is
        // theirs, quotes and all.
        let world = drop_world().await;
        let terminal = world.create_terminal("/api/v1/sessions/s1/terminals").await;
        world.cd(&terminal, &world.wt).await;
        let resp = world.drop_on(&terminal, "it%27s%20%22final%22.txt").await;
        assert_eq!(resp.status(), StatusCode::OK);
        let body: serde_json::Value = serde_json::from_str(&body_text(resp).await).unwrap();
        assert_eq!(body["saved_name"], "it's \"final\".txt");
        assert_eq!(body["renamed"], false);
        assert!(world.wt.join("it's \"final\".txt").exists());
    }

    #[tokio::test]
    async fn dropping_on_the_agent_s_terminal_outside_the_worktree_refreshes_nothing() {
        // The shell was `cd`'d out of the worktree, so the file landed somewhere
        // git is not looking. Refreshing would be a lie about what changed.
        let world = drop_world().await;
        let terminal = world.create_terminal("/api/v1/sessions/s1/terminals").await;
        let outside = world.root.join("outside");
        std::fs::create_dir_all(&outside).unwrap();
        world.cd(&terminal, &outside).await;
        let (generation, _) = world.refreshes();

        let resp = world.drop_on(&terminal, "shot.png").await;
        assert_eq!(resp.status(), StatusCode::OK);

        let (generation_after, refreshes) = world.refreshes();
        assert_eq!(generation_after, generation, "nothing to invalidate");
        assert!(refreshes.is_empty(), "got {refreshes:?}");
    }

    #[tokio::test]
    async fn a_sibling_whose_path_starts_with_the_worktree_s_is_not_inside_the_worktree() {
        // `/w/wt-extra` starts with `/w/wt` as TEXT and is not inside it. A string
        // prefix check passes this and refreshes an agent whose worktree never
        // changed.
        let world = drop_world().await;
        let terminal = world.create_terminal("/api/v1/sessions/s1/terminals").await;
        let sibling = world.root.join("wt-extra");
        std::fs::create_dir_all(&sibling).unwrap();
        assert!(
            sibling
                .to_string_lossy()
                .starts_with(world.wt.to_string_lossy().as_ref()),
            "the fixture must actually set the trap"
        );
        world.cd(&terminal, &sibling).await;
        let (generation, _) = world.refreshes();

        let resp = world.drop_on(&terminal, "shot.png").await;
        assert_eq!(resp.status(), StatusCode::OK);

        let (generation_after, refreshes) = world.refreshes();
        assert_eq!(generation_after, generation);
        assert!(
            refreshes.is_empty(),
            "a sibling directory is not containment, got {refreshes:?}"
        );
    }

    #[tokio::test]
    async fn dropping_on_a_project_terminal_refreshes_nothing_even_inside_a_worktree() {
        // A project terminal has no agent pane behind it, so there is nothing to
        // refresh, and that stays true when the shell happens to sit inside an
        // agent's worktree.
        let world = drop_world().await;
        let terminal = world.create_terminal("/api/v1/projects/p1/terminals").await;
        world.cd(&terminal, &world.wt).await;
        let (generation, _) = world.refreshes();

        let resp = world.drop_on(&terminal, "shot.png").await;
        assert_eq!(resp.status(), StatusCode::OK);

        let (generation_after, refreshes) = world.refreshes();
        assert_eq!(generation_after, generation);
        assert!(refreshes.is_empty(), "got {refreshes:?}");
    }

    /// A project terminal belongs to no agent, so the drop has no agent
    /// worktree to hold; what keeps it out of a worktree being removed is the
    /// hold on the folder the file would actually land in, which is wherever
    /// the shell stands. Its shell has `cd`'d into an agent's worktree whose
    /// removal has begun: the drop is refused with 409 and writes nothing.
    #[tokio::test]
    async fn a_drop_on_a_terminal_standing_inside_a_worktree_being_removed_is_refused() {
        let world = drop_world().await;
        let terminal = world.create_terminal("/api/v1/projects/p1/terminals").await;
        world.cd(&terminal, &world.wt).await;
        let _removal = world.handle.worktree_ops().announce_removal(&world.wt);

        let resp = world.drop_on(&terminal, "shot.png").await;
        assert_eq!(resp.status(), StatusCode::CONFLICT);
        assert_eq!(
            header(&resp, dux_core::answer::REASON_HEADER),
            Some("in-the-way")
        );
        let body = body_json(resp).await;
        assert_eq!(body["error"], "in-the-way");
        assert!(
            body["message"]
                .as_str()
                .unwrap()
                .contains("removing the worktree")
        );
        assert!(
            !world.wt.join("shot.png").exists(),
            "nothing may be written into a folder being removed"
        );
    }

    #[tokio::test]
    async fn dropping_on_a_standalone_terminal_refreshes_nothing_even_inside_a_worktree() {
        // A standalone terminal is owned by nothing at all. Same answer, and the
        // `cd` into the worktree is what makes the test about OWNERSHIP rather
        // than about the directory it happened to open in.
        let world = drop_world().await;
        let terminal = world.create_terminal("/api/v1/terminals").await;
        world.cd(&terminal, &world.wt).await;
        let (generation, _) = world.refreshes();

        let resp = world.drop_on(&terminal, "shot.png").await;
        assert_eq!(resp.status(), StatusCode::OK);

        let (generation_after, refreshes) = world.refreshes();
        assert_eq!(generation_after, generation);
        assert!(refreshes.is_empty(), "got {refreshes:?}");
    }

    #[tokio::test]
    async fn a_refused_drop_refreshes_nothing() {
        // Nothing was written, so there is nothing to tell the Changes pane
        // about.
        let world = drop_world().await;
        let (generation, _) = world.refreshes();

        let resp = world.drop_on("s1-slot", "..%2F..%2Fescaped.png").await;
        assert_eq!(resp.status(), StatusCode::BAD_REQUEST);
        assert_eq!(
            header(&resp, dux_core::answer::REASON_HEADER),
            Some("invalid")
        );
        assert_eq!(
            header(&resp, dux_core::client::stated::FIELD_HEADER),
            Some("filename")
        );

        let (generation_after, refreshes) = world.refreshes();
        assert_eq!(generation_after, generation);
        assert!(refreshes.is_empty(), "got {refreshes:?}");
    }

    #[tokio::test]
    async fn dropping_a_screenshot_on_an_agent_saves_it_in_the_upload_directory() {
        // The journey: someone drags a screenshot onto their agent's pane. The
        // file goes to the agent's upload directory, out of the way of git, and
        // the route hands back the path, because the path is what the browser
        // pastes.
        let (_tmp, wt, app) = router();
        let resp = app
            .oneshot(drop_req(
                "pty=s1-slot&filename=Screen%20Shot.png",
                b"\x89PNG-ish".to_vec(),
            ))
            .await
            .unwrap();
        assert_eq!(resp.status(), StatusCode::OK);
        let body: serde_json::Value = serde_json::from_str(&body_text(resp).await).unwrap();

        assert_eq!(body["saved_name"], "screen-shot.png");
        assert_eq!(body["requested_name"], "Screen Shot.png");
        assert_eq!(body["renamed"], true);
        let path = std::path::PathBuf::from(body["path"].as_str().unwrap());
        let uploads = wt.join(".dux").join("uploads");
        assert_eq!(
            std::fs::canonicalize(path.parent().unwrap()).unwrap(),
            std::fs::canonicalize(&uploads).unwrap(),
            "must land in the agent's upload directory"
        );
        assert_eq!(
            std::fs::read(&path).unwrap(),
            b"\x89PNG-ish",
            "the file must be readable at the path the route reported"
        );
        // Created with the directory, so git reports nothing at all: not the
        // screenshot, not the ignore file, not the directory.
        assert_eq!(
            std::fs::read_to_string(uploads.join(".gitignore")).unwrap(),
            "*\n"
        );
    }

    /// The way a BROWSER actually addresses an agent's first tab.
    ///
    /// The slot tab's id is generated and the session merely points at it, so
    /// the client's URL grammar spells "whichever tab is in the slot" as the
    /// SESSION id, and the pane carries that placeholder into every id it
    /// sends, this upload included. The agent PTY socket accepts the same
    /// spelling and resolves it server-side, so the upload route has to resolve
    /// it too, or the one pane every agent has cannot attach a file at all.
    ///
    /// Every other test in this file names the slot tab by its real id, which
    /// is a spelling the browser has no way to produce for this pane.
    mod addressed_by_the_bare_agent_id {
        use super::*;

        #[tokio::test]
        async fn a_pane_drop_lands_in_the_upload_directory() {
            let (_tmp, wt, app) = router();
            let resp = app
                .oneshot(drop_req("pty=s1&filename=shot.png", b"png".to_vec()))
                .await
                .unwrap();
            assert_eq!(
                resp.status(),
                StatusCode::OK,
                "a live agent's own pane must not be refused as unknown: {}",
                body_text(resp).await
            );
            assert_eq!(
                std::fs::read(wt.join(".dux/uploads/shot.png")).unwrap(),
                b"png"
            );
        }

        #[tokio::test]
        async fn a_tree_drop_lands_in_the_folder_that_was_dropped_on() {
            // The editor's file tree addresses an agent root by its session id
            // too (`rootPtyId`).
            let (_tmp, wt, app) = router();
            std::fs::create_dir_all(wt.join("assets")).unwrap();
            let resp = app
                .oneshot(drop_req(
                    "pty=s1&filename=logo.png&dir=assets",
                    b"bytes".to_vec(),
                ))
                .await
                .unwrap();
            assert_eq!(resp.status(), StatusCode::OK, "{}", body_text(resp).await);
            assert_eq!(std::fs::read(wt.join("assets/logo.png")).unwrap(), b"bytes");
        }

        #[tokio::test]
        async fn a_pane_drop_is_refused_while_another_device_holds_the_terminal() {
            // The courtesy check reads the same ownership map the terminal
            // socket writes, and the socket records the SLOT TAB's id. Asked
            // with the placeholder spelling it must still find that record, or
            // the check silently never fires for the one pane every agent has.
            let world = drop_world().await;
            let slot = world
                .handle
                .slot_tab_id("s1".to_string())
                .await
                .expect("the engine answers")
                .expect("the fixture agent has a slot tab");
            world.state.give_input_to(&slot, 7);

            let resp = world
                .app
                .clone()
                .oneshot(drop_req(
                    "pty=s1&filename=shot.png&conn=99",
                    b"png".to_vec(),
                ))
                .await
                .unwrap();
            assert_eq!(resp.status(), StatusCode::LOCKED);
            assert_eq!(
                header(&resp, dux_core::answer::REASON_HEADER),
                Some("driven")
            );
            assert!(
                !world.wt.join(".dux").exists(),
                "a refused drop must write nothing"
            );
        }

        #[tokio::test]
        async fn a_take_over_while_the_body_arrives_refuses_and_writes_nothing() {
            let world = drop_world().await;
            let state = world.state.clone();
            let body = axum::body::Body::from_stream(futures_util::stream::once(async move {
                state.give_input_to("s1-slot", 7);
                Ok::<_, std::io::Error>(axum::body::Bytes::from_static(b"png"))
            }));
            let resp = world
                .app
                .clone()
                .oneshot(
                    Request::builder()
                        .method("POST")
                        .uri("/api/v1/file-drop?pty=s1-slot&filename=shot.png&conn=99")
                        .body(body)
                        .unwrap(),
                )
                .await
                .unwrap();
            assert_eq!(resp.status(), StatusCode::LOCKED);
            assert_eq!(
                header(&resp, dux_core::answer::REASON_HEADER),
                Some("driven")
            );
            assert!(
                !world.wt.join(".dux").exists(),
                "a drop refused after its body arrived must write nothing"
            );
        }

        #[tokio::test]
        async fn a_drop_refreshes_that_agent_s_changed_files() {
            let world = drop_world().await;
            let (generation, _) = world.refreshes();

            let resp = world.drop_on("s1", "shot.png").await;
            assert_eq!(resp.status(), StatusCode::OK);

            let (generation_after, refreshes) = world.refreshes();
            assert!(
                generation_after > generation,
                "the cache must be invalidated"
            );
            assert_eq!(refreshes.len(), 1, "got {refreshes:?}");
            assert_eq!(
                std::fs::canonicalize(&refreshes[0]).unwrap(),
                std::fs::canonicalize(&world.wt).unwrap(),
            );
        }
    }

    #[tokio::test]
    async fn an_over_long_id_is_refused_without_echoing_all_of_it() {
        // The length bound is checked before anything else, so its refusal
        // is the one place the echoed id has not already been bounded.
        // Truncation is by CHARACTER: byte slicing panics inside a
        // multi-byte one, and a name full of them is exactly what a client
        // can send.
        let world = drop_world().await;
        let long: String = std::iter::repeat_n('é', 4096).collect();
        let resp = world.drop_on(&long, "notes.md").await;
        assert_eq!(resp.status(), StatusCode::NOT_FOUND);
        assert_eq!(
            header(&resp, dux_core::answer::REASON_HEADER),
            Some("unknown")
        );
        assert_eq!(
            header(&resp, dux_core::answer::SUBJECT_HEADER),
            Some("terminal")
        );
        let body = body_json(resp).await;
        let msg = body["message"].as_str().unwrap();
        assert!(msg.contains('…'), "got: {msg}");
        assert!(msg.chars().count() < 300, "the whole id was echoed back");
    }

    #[tokio::test]
    async fn the_upload_route_stores_a_posted_text_file_byte_for_byte() {
        // A ROUTE-CONTRACT test, and nothing more. Be honest about its reach:
        // it posts a `.txt` through the ordinary upload route and would pass
        // with the entire long-paste client feature reverted, because the
        // DECISION to turn a paste into a file is client-side
        // (`lib/clipboardPaste.ts`) and never touches this crate.
        //
        // It earns its place anyway: the client feature rests on the promise
        // that whatever it posts comes back off disk unchanged, since the whole
        // point is that the agent opens the file and reads what was on the
        // clipboard. This is where that promise is pinned.
        //
        // The content is deliberately awkward: non-Latin text, an emoji outside
        // the BMP, a CRLF and a lone LF. Any re-encoding, newline normalization
        // or BOM on the way through would show up here as different bytes.
        let (_tmp, wt, app) = router();
        let text = "エラーログ\r\nline two\n🙂 done";
        let resp = app
            .oneshot(drop_req(
                "pty=s1-slot&filename=pasted-2026-08-09-141530.txt",
                text.as_bytes().to_vec(),
            ))
            .await
            .unwrap();
        assert_eq!(resp.status(), StatusCode::OK);
        let body: serde_json::Value = serde_json::from_str(&body_text(resp).await).unwrap();

        assert_eq!(body["saved_name"], "pasted-2026-08-09-141530.txt");
        let path = std::path::PathBuf::from(body["path"].as_str().unwrap());
        assert_eq!(
            std::fs::canonicalize(path.parent().unwrap()).unwrap(),
            std::fs::canonicalize(wt.join(".dux").join("uploads")).unwrap(),
            "a pasted document goes to the same upload directory a dropped file does"
        );
        assert_eq!(
            std::fs::read(&path).unwrap(),
            text.as_bytes(),
            "the saved file must be the pasted text byte for byte"
        );
    }

    #[tokio::test]
    async fn a_configured_upload_directory_is_where_an_agent_drop_actually_lands() {
        // Every other test in this file exercises the DEFAULT `.dux/uploads`,
        // so nothing proved the configured value reaches the drop at all: the
        // whole chain from `config.toml` through the engine's destination to
        // the walk that creates the directory could have been ignoring it and
        // every one of them would still pass. A nested, multi-component,
        // non-hidden path so the parent-creating walk is exercised too.
        let (_tmp, wt, app) = router_with_upload_directory("tmp/dux/drops");
        let resp = app
            .oneshot(drop_req("pty=s1-slot&filename=shot.png", b"png".to_vec()))
            .await
            .unwrap();
        assert_eq!(resp.status(), StatusCode::OK);
        let body: serde_json::Value = serde_json::from_str(&body_text(resp).await).unwrap();

        let path = std::path::PathBuf::from(body["path"].as_str().unwrap());
        let uploads = wt.join("tmp").join("dux").join("drops");
        assert_eq!(
            std::fs::canonicalize(path.parent().unwrap()).unwrap(),
            std::fs::canonicalize(&uploads).unwrap(),
            "the configured directory is the one that must be used"
        );
        assert_eq!(std::fs::read(&path).unwrap(), b"png");
        assert_eq!(
            std::fs::read_to_string(uploads.join(".gitignore")).unwrap(),
            "*\n"
        );
        assert!(
            !wt.join(".dux").exists(),
            "the default must not be created alongside the configured one"
        );
    }

    #[tokio::test]
    async fn dropping_on_a_terminal_still_lands_in_its_own_working_directory() {
        // The narrowing stops at agents. This is the same worktree the agent
        // above uploads into, so the assertion that matters is that the file
        // did NOT go to `.dux/uploads`: a terminal is where the user is
        // working, and that is where a dropped file belongs.
        let world = drop_world().await;
        let terminal = world.create_terminal("/api/v1/sessions/s1/terminals").await;
        world.cd(&terminal, &world.wt).await;

        let resp = world.drop_on(&terminal, "shot.png").await;
        assert_eq!(resp.status(), StatusCode::OK);
        let body: serde_json::Value = serde_json::from_str(&body_text(resp).await).unwrap();
        let path = std::path::PathBuf::from(body["path"].as_str().unwrap());
        assert_eq!(
            std::fs::canonicalize(path.parent().unwrap()).unwrap(),
            std::fs::canonicalize(&world.wt).unwrap(),
        );
        assert!(
            !world.wt.join(".dux").exists(),
            "a terminal drop must not create an upload directory"
        );
    }

    #[tokio::test]
    async fn dropping_the_same_name_twice_is_reported_with_the_new_name() {
        let (_tmp, _wt, app) = router();
        let first = app
            .clone()
            .oneshot(drop_req("pty=s1-slot&filename=shot.png", b"one".to_vec()))
            .await
            .unwrap();
        assert_eq!(first.status(), StatusCode::OK);
        let second = app
            .oneshot(drop_req("pty=s1-slot&filename=shot.png", b"two".to_vec()))
            .await
            .unwrap();
        assert_eq!(second.status(), StatusCode::OK);
        let body: serde_json::Value = serde_json::from_str(&body_text(second).await).unwrap();
        assert_eq!(body["renamed"], true);
        assert_eq!(body["requested_name"], "shot.png");
        assert_ne!(body["saved_name"], "shot.png");
        // The browser reports the PAIR, so both halves have to come back.
        assert_eq!(
            std::fs::read(body["path"].as_str().unwrap()).unwrap(),
            b"two"
        );
    }

    #[tokio::test]
    async fn a_traversing_filename_is_refused_and_writes_nothing() {
        let (tmp, _wt, app) = router();
        let resp = app
            .oneshot(drop_req(
                "pty=s1-slot&filename=..%2F..%2Fescaped.png",
                b"x".to_vec(),
            ))
            .await
            .unwrap();
        assert_eq!(resp.status(), StatusCode::BAD_REQUEST);
        assert_eq!(
            header(&resp, dux_core::answer::REASON_HEADER),
            Some("invalid")
        );
        assert_eq!(
            header(&resp, dux_core::client::stated::FIELD_HEADER),
            Some("filename")
        );
        let body = body_json(resp).await;
        let msg = body["message"].as_str().unwrap();
        assert!(
            msg.contains("path separator"),
            "the refusal must name its reason, got: {msg}"
        );
        assert!(!tmp.path().join("escaped.png").exists());
    }

    #[tokio::test]
    async fn an_over_size_file_is_refused_with_a_message_naming_the_setting() {
        // A terse framework rejection ("length limit exceeded") tells the user
        // nothing they can act on, so the route replaces it with one that names
        // the limit and the setting that moves it.
        let (_tmp, wt, app) = router_with_limits(16, 4);
        let resp = app
            .oneshot(drop_req("pty=s1-slot&filename=big.png", vec![0u8; 4096]))
            .await
            .unwrap();
        assert_eq!(resp.status(), StatusCode::PAYLOAD_TOO_LARGE);
        assert_eq!(
            header(&resp, dux_core::answer::REASON_HEADER),
            Some("too-large")
        );
        let body = body_json(resp).await;
        let msg = body["message"].as_str().unwrap();
        assert!(msg.contains("16 byte limit"), "got: {msg}");
        assert!(msg.contains("file_drop_max_bytes"), "got: {msg}");
        assert!(msg.contains("Nothing was written"), "got: {msg}");
        assert!(
            std::fs::read_dir(&wt).unwrap().next().is_none(),
            "a refused upload must leave the destination untouched"
        );
    }

    #[tokio::test]
    async fn a_zero_size_cap_switches_file_drop_off() {
        let (_tmp, wt, app) = router_with_limits(0, 4);
        let resp = app
            .oneshot(drop_req("pty=s1-slot&filename=shot.png", b"x".to_vec()))
            .await
            .unwrap();
        assert_eq!(resp.status(), StatusCode::UNPROCESSABLE_ENTITY);
        assert_eq!(
            header(&resp, dux_core::answer::REASON_HEADER),
            Some("refused")
        );
        let body = body_json(resp).await;
        let msg = body["message"].as_str().unwrap();
        assert!(msg.contains("switched off"), "got: {msg}");
        assert!(std::fs::read_dir(&wt).unwrap().next().is_none());
    }

    #[tokio::test]
    async fn a_refused_drop_reads_its_body_to_the_end_before_answering() {
        // Answering with the body unread closes the connection under the
        // client's upload, and the browser sees a reset instead of the refusal.
        use futures_util::StreamExt;
        use std::sync::Arc;
        use std::sync::atomic::{AtomicBool, Ordering};

        let (_tmp, _wt, app) = router_with_limits(0, 4);
        let finished = Arc::new(AtomicBool::new(false));
        let flag = Arc::clone(&finished);
        let chunks = futures_util::stream::iter([b"first".as_slice(), b"last".as_slice()]).map(
            move |chunk| {
                if chunk == b"last" {
                    flag.store(true, Ordering::SeqCst);
                }
                Ok::<_, std::io::Error>(axum::body::Bytes::from_static(chunk))
            },
        );
        let resp = app
            .oneshot(
                Request::builder()
                    .method("POST")
                    .uri("/api/v1/file-drop?pty=s1-slot&filename=shot.png")
                    .body(axum::body::Body::from_stream(chunks))
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(resp.status(), StatusCode::UNPROCESSABLE_ENTITY);
        assert!(
            finished.load(Ordering::SeqCst),
            "the refused body must be read to its end"
        );
    }

    #[tokio::test]
    async fn a_body_that_fails_to_arrive_is_not_called_too_large() {
        let (_tmp, wt, app) = router();
        let body = axum::body::Body::from_stream(futures_util::stream::once(async {
            Err::<axum::body::Bytes, _>(std::io::Error::other("connection reset"))
        }));
        let resp = app
            .oneshot(
                Request::builder()
                    .method("POST")
                    .uri("/api/v1/file-drop?pty=s1-slot&filename=shot.png")
                    .body(body)
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(resp.status(), StatusCode::BAD_REQUEST);
        assert_eq!(
            header(&resp, dux_core::answer::REASON_HEADER),
            Some("invalid")
        );
        let body = body_json(resp).await;
        let msg = body["message"].as_str().unwrap();
        assert!(!msg.contains("file_drop_max_bytes"), "got: {msg}");
        assert!(std::fs::read_dir(&wt).unwrap().next().is_none());
    }

    #[tokio::test]
    async fn an_unknown_pty_is_not_found() {
        let (_tmp, _wt, app) = router();
        let resp = app
            .oneshot(drop_req("pty=nobody&filename=shot.png", b"x".to_vec()))
            .await
            .unwrap();
        assert_eq!(resp.status(), StatusCode::NOT_FOUND);
        assert_eq!(
            header(&resp, dux_core::answer::REASON_HEADER),
            Some("unknown")
        );
        assert_eq!(
            header(&resp, dux_core::answer::SUBJECT_HEADER),
            Some("terminal")
        );
        let body = body_json(resp).await;
        let msg = body["message"].as_str().unwrap();
        assert!(
            msg.starts_with("nothing on this server answers to "),
            "unknown_pane follows 'Could not save <file>: ' and must start lower-case: {msg}"
        );
        assert!(
            body["segments"]
                .as_array()
                .is_some_and(|segs| segs.iter().any(|s| s["name"] == "nobody")),
            "{body}"
        );
    }

    #[tokio::test]
    async fn dropping_on_a_terminal_lands_where_the_shell_actually_is_after_a_cd() {
        // The journey the spawn directory would get wrong: open a terminal, type
        // `cd` somewhere else, then drop a file on it. The file has to land where
        // the user actually IS. Asserting only that it lands in the worktree
        // would pass with the stored spawn directory, which is the bug.
        let tmp = dux_core::test_scratch::ScratchDir::new();
        let root = tmp.path().to_path_buf();
        let wt = root.join("wt");
        let elsewhere = wt.join("deep").join("nested");
        std::fs::create_dir_all(&elsewhere).unwrap();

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
        }
        let mut engine = crate::test_support::bootstrap_test_engine(&paths).unwrap();
        // A plain, always-present shell, so the test does not depend on whatever
        // the machine's own terminal setting happens to be.
        engine.config.terminal.command = "/bin/sh".to_string();
        engine.config.terminal.args = vec![];
        let handle = crate::test_support::spawn_test_engine(engine, &tmp);
        let app = crate::server::build_app(
            handle.clone(),
            Router::<AppState>::new(),
            crate::server::RouterParams::plain_http(),
        );

        let created = app
            .clone()
            .oneshot(
                Request::builder()
                    .method("POST")
                    .uri("/api/v1/sessions/s1/terminals")
                    .body(axum::body::Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(created.status(), StatusCode::CREATED);
        let created: serde_json::Value = serde_json::from_str(&body_text(created).await).unwrap();
        let terminal_id = created["terminal_id"].as_str().unwrap().to_string();

        // Type the `cd`, then wait for the shell to have actually done it by
        // watching its own working directory change. Watching the state we care
        // about is deterministic in a way a fixed sleep is not.
        handle.write_pty(terminal_id.clone(), b"cd deep/nested\n".to_vec());
        let want = std::fs::canonicalize(&elsewhere).unwrap();
        let mut arrived = false;
        for _ in 0..200 {
            if let Ok(Ok(Some(dest))) = handle.file_drop_destination(terminal_id.clone()).await
                && let Ok(dir) = dest.open()
                && std::fs::canonicalize(dir.path()).ok() == Some(want.clone())
            {
                arrived = true;
                break;
            }
            tokio::time::sleep(std::time::Duration::from_millis(10)).await;
        }
        assert!(arrived, "the shell never reported the new directory");

        let resp = app
            .oneshot(drop_req(
                &format!("pty={terminal_id}&filename=shot.png"),
                b"png".to_vec(),
            ))
            .await
            .unwrap();
        assert_eq!(resp.status(), StatusCode::OK);
        let body: serde_json::Value = serde_json::from_str(&body_text(resp).await).unwrap();
        let path = std::path::PathBuf::from(body["path"].as_str().unwrap());
        assert_eq!(
            std::fs::canonicalize(path.parent().unwrap()).unwrap(),
            want,
            "the file landed where the terminal was opened, not where it is now"
        );
        assert_eq!(std::fs::read(&path).unwrap(), b"png");
    }

    /// The DURABLE intent: a file dropped onto the editor's file tree is "add
    /// this to my project", so it lands in the tree directory the user dropped
    /// on, as an ordinary visible file, and never in the invisible upload
    /// directory an agent-pane drop uses.
    mod editor_tree_drop {
        use super::*;

        /// The worktree as the drop reports it: the engine hands the session's
        /// folder to the drop unchanged, and the drop reads it back through
        /// `/proc/self/fd` on Linux, so resolved there and as built elsewhere.
        fn reported_as(folder: &std::path::Path) -> std::path::PathBuf {
            #[cfg(target_os = "linux")]
            let reported = folder.canonicalize().unwrap();
            #[cfg(not(target_os = "linux"))]
            let reported = folder.to_path_buf();
            reported
        }

        /// A drop naming a tree directory. `dir` is what separates the two
        /// intents on the wire; everything else is the same upload route.
        fn tree_drop(pty: &str, filename: &str, dir: &str) -> Request<axum::body::Body> {
            drop_req(
                &format!("pty={pty}&filename={filename}&dir={dir}"),
                b"bytes".to_vec(),
            )
        }

        #[tokio::test]
        async fn a_tree_drop_keeps_its_exact_name() {
            // Only the agent's upload folder slugifies; a file added to the
            // project keeps the name the user gave it.
            let (_tmp, wt, app) = router();
            let resp = app
                .oneshot(tree_drop("s1-slot", "Report%20Q3%20(draft).PDF", ""))
                .await
                .unwrap();
            assert_eq!(resp.status(), StatusCode::OK);
            let body: serde_json::Value = serde_json::from_str(&body_text(resp).await).unwrap();
            assert_eq!(body["saved_name"], "Report Q3 (draft).PDF");
            assert_eq!(body["renamed"], false);
            assert!(wt.join("Report Q3 (draft).PDF").exists());
        }

        #[tokio::test]
        async fn dropping_on_a_folder_row_saves_a_visible_file_in_that_folder() {
            let (_tmp, wt, app) = router();
            std::fs::create_dir_all(wt.join("assets")).unwrap();

            let resp = app
                .oneshot(tree_drop("s1-slot", "logo.png", "assets"))
                .await
                .unwrap();
            assert_eq!(resp.status(), StatusCode::OK, "{}", "folder drop");
            let body: serde_json::Value = serde_json::from_str(&body_text(resp).await).unwrap();

            assert_eq!(body["saved_name"], "logo.png");
            assert_eq!(body["renamed"], false);
            assert_eq!(
                std::fs::read(wt.join("assets/logo.png")).unwrap(),
                b"bytes",
                "the file must be where the user dropped it"
            );
            assert!(
                !wt.join("assets/.gitignore").exists(),
                "a durable drop must not hide itself from git"
            );
            assert!(
                !wt.join(".dux").exists(),
                "the uploads directory must not be created, let alone used"
            );
        }

        #[tokio::test]
        async fn dropping_on_empty_tree_space_saves_at_the_worktree_root() {
            // Empty space is the ROOT, and the root travels as the empty
            // string, so this also pins that encoding.
            let (_tmp, wt, app) = router();
            let resp = app
                .oneshot(tree_drop("s1-slot", "notes.md", ""))
                .await
                .unwrap();
            assert_eq!(resp.status(), StatusCode::OK);
            let body: serde_json::Value = serde_json::from_str(&body_text(resp).await).unwrap();
            assert_eq!(
                std::path::PathBuf::from(body["path"].as_str().unwrap()),
                reported_as(&wt).join("notes.md")
            );
            assert!(!wt.join(".dux").exists());
        }

        #[tokio::test]
        async fn a_drop_of_several_files_saves_every_one_of_them() {
            // One request per file, which is what the browser sends, and the
            // point is that the second does not disturb the first.
            let (_tmp, wt, app) = router();
            std::fs::create_dir_all(wt.join("docs")).unwrap();
            for name in ["one.md", "two.md", "three.md"] {
                let resp = app
                    .clone()
                    .oneshot(tree_drop("s1-slot", name, "docs"))
                    .await
                    .unwrap();
                assert_eq!(resp.status(), StatusCode::OK, "saving {name}");
            }
            for name in ["one.md", "two.md", "three.md"] {
                assert!(wt.join("docs").join(name).exists(), "{name} is missing");
            }
        }

        #[tokio::test]
        async fn a_collision_keeps_the_existing_file_and_reports_the_new_name() {
            // The editor's MOVE refuses an occupied destination outright,
            // because the user named that exact destination. A DROP names no
            // destination name at all, so the upload route's suffix applies
            // instead. Both promises are the same where it counts: the file
            // already there is never overwritten, and the browser is told
            // which name was actually used.
            let (_tmp, wt, app) = router();
            std::fs::write(wt.join("notes.md"), "mine\n").unwrap();

            let resp = app
                .oneshot(tree_drop("s1-slot", "notes.md", ""))
                .await
                .unwrap();
            assert_eq!(resp.status(), StatusCode::OK);
            let body: serde_json::Value = serde_json::from_str(&body_text(resp).await).unwrap();

            assert_eq!(body["renamed"], true);
            assert_eq!(body["requested_name"], "notes.md");
            assert_ne!(body["saved_name"], "notes.md");
            assert_eq!(
                std::fs::read_to_string(wt.join("notes.md")).unwrap(),
                "mine\n",
                "not one byte of the existing file may change"
            );
            assert_eq!(
                std::fs::read(body["path"].as_str().unwrap()).unwrap(),
                b"bytes"
            );
        }

        #[tokio::test]
        async fn a_non_latin_name_survives_a_tree_drop_exactly_as_dropped() {
            let (_tmp, wt, app) = router();
            let resp = app
                .oneshot(tree_drop(
                    "s1-slot",
                    "%E8%A8%AD%E8%A8%88%E3%83%A1%E3%83%A2.md",
                    "",
                ))
                .await
                .unwrap();
            assert_eq!(resp.status(), StatusCode::OK);
            let body: serde_json::Value = serde_json::from_str(&body_text(resp).await).unwrap();
            assert_eq!(body["saved_name"], "設計メモ.md");
            assert!(wt.join("設計メモ.md").exists());
        }

        #[tokio::test]
        async fn a_directory_escaping_the_worktree_is_refused_and_writes_nothing() {
            let (tmp, wt, app) = router();
            let resp = app
                .oneshot(tree_drop("s1-slot", "escaped.png", "..%2F.."))
                .await
                .unwrap();
            assert_eq!(resp.status(), StatusCode::BAD_REQUEST);
            assert_eq!(
                header(&resp, dux_core::answer::REASON_HEADER),
                Some("invalid")
            );
            assert_eq!(
                header(&resp, dux_core::client::stated::FIELD_HEADER),
                Some("dir")
            );
            let body = body_json(resp).await;
            let msg = body["message"].as_str().unwrap();
            assert!(msg.contains("not inside the worktree"), "got: {msg}");
            assert!(!tmp.path().join("escaped.png").exists());
            assert!(!wt.join("escaped.png").exists());
        }

        #[tokio::test]
        async fn the_git_directory_is_refused() {
            let (_tmp, wt, app) = router();
            std::fs::create_dir_all(wt.join(".git/hooks")).unwrap();
            let resp = app
                .oneshot(tree_drop("s1-slot", "pre-commit", ".git%2Fhooks"))
                .await
                .unwrap();
            assert_eq!(resp.status(), StatusCode::BAD_REQUEST);
            assert_eq!(
                header(&resp, dux_core::answer::REASON_HEADER),
                Some("invalid")
            );
            assert_eq!(
                header(&resp, dux_core::client::stated::FIELD_HEADER),
                Some("dir")
            );
            let body = body_json(resp).await;
            let msg = body["message"].as_str().unwrap();
            assert!(msg.contains("git directory"), "got: {msg}");
            assert!(!wt.join(".git/hooks/pre-commit").exists());
        }

        #[tokio::test]
        async fn a_directory_that_is_really_a_file_is_refused() {
            // The browser resolves a drop on a FILE row to that file's parent,
            // so a file arriving here means a stale tree or a made-up request.
            // Writing into it is impossible, so say so rather than failing
            // opaquely.
            let (_tmp, wt, app) = router();
            std::fs::write(wt.join("README.md"), "x").unwrap();
            let resp = app
                .oneshot(tree_drop("s1-slot", "logo.png", "README.md"))
                .await
                .unwrap();
            assert_eq!(resp.status(), StatusCode::BAD_REQUEST);
            assert_eq!(
                header(&resp, dux_core::answer::REASON_HEADER),
                Some("invalid")
            );
            assert_eq!(
                header(&resp, dux_core::client::stated::FIELD_HEADER),
                Some("dir")
            );
            let body = body_json(resp).await;
            let msg = body["message"].as_str().unwrap();
            assert!(msg.contains("README.md"), "the refusal must name it: {msg}");
            assert!(
                body["segments"]
                    .as_array()
                    .is_some_and(|segs| segs.iter().any(|s| s["name"] == "README.md")),
                "{body}"
            );
        }

        #[tokio::test]
        async fn a_missing_directory_is_refused_rather_than_created() {
            // The wording is asserted, not only the status. The browser's tree
            // is a lazy cache, so this is the ordinary stale-tree journey: a raw
            // `No such file or directory (os error 2)` would pass a status-only
            // assertion, while every other refusal on this path is a sentence.
            let (_tmp, wt, app) = router();
            let resp = app
                .oneshot(tree_drop("s1-slot", "logo.png", "nope"))
                .await
                .unwrap();
            assert_eq!(resp.status(), StatusCode::NOT_FOUND);
            assert_eq!(
                header(&resp, dux_core::answer::REASON_HEADER),
                Some("unknown")
            );
            assert_eq!(
                header(&resp, dux_core::answer::SUBJECT_HEADER),
                Some("folder")
            );
            let body = body_json(resp).await;
            let msg = body["message"].as_str().unwrap();
            assert!(msg.contains("nope"), "the refusal must name it: {msg}");
            assert!(
                msg.contains("not there any more") && msg.contains("nothing was saved"),
                "the refusal must be in the user's words: {msg}"
            );
            assert!(
                !msg.contains("os error"),
                "an errno is not a sentence: {msg}"
            );
            assert!(
                body["segments"]
                    .as_array()
                    .is_some_and(|segs| segs.iter().any(|s| s["name"] == "nope")),
                "{body}"
            );
            assert!(!wt.join("nope").exists());
        }

        /// The courtesy input-ownership check is SKIPPED for a tree drop, and
        /// this is the test that pins the skip.
        ///
        /// It matters because the skip is otherwise invisible: deleting
        /// `query.dir.is_none() &&` from the condition left every other test in
        /// this file green, since none of them sets `conn` at all. A browser
        /// really does carry a terminal-socket id (it holds one per pane it has
        /// attached to), so without the skip a durable save into the user's own
        /// project could be refused by a check about pasting into a terminal
        /// that this drop never goes near.
        #[tokio::test]
        async fn a_tree_drop_is_saved_even_while_another_device_holds_the_terminal() {
            let world = drop_world().await;
            // Somebody ELSE owns input on this agent's PTY.
            world.state.give_input_to("s1-slot", 7);
            assert!(
                world.state.input_held_elsewhere("s1-slot", 99).is_some(),
                "the fixture must actually put input in another connection's hands"
            );

            let resp = world
                .app
                .clone()
                .oneshot(drop_req(
                    "pty=s1-slot&filename=notes.md&dir=&conn=99",
                    b"bytes".to_vec(),
                ))
                .await
                .unwrap();
            assert_eq!(
                resp.status(),
                StatusCode::OK,
                "a tree drop pastes nothing into any terminal, so who holds \
                 input has nothing to do with it: {}",
                body_text(resp).await
            );
            assert_eq!(std::fs::read(world.wt.join("notes.md")).unwrap(), b"bytes");
        }

        /// The other direction, so the pair proves the check exists rather than
        /// merely that it does not fire. A PANE drop ends in a paste over the
        /// terminal socket, and a viewer who cannot write is better told before
        /// a file is written than after.
        #[tokio::test]
        async fn a_pane_drop_is_refused_while_another_device_holds_the_terminal() {
            let world = drop_world().await;
            world.state.give_input_to("s1-slot", 7);

            let resp = world
                .app
                .clone()
                .oneshot(drop_req(
                    "pty=s1-slot&filename=shot.png&conn=99",
                    b"png".to_vec(),
                ))
                .await
                .unwrap();
            assert_eq!(resp.status(), StatusCode::LOCKED);
            assert_eq!(
                header(&resp, dux_core::answer::REASON_HEADER),
                Some("driven")
            );
            let msg = body_text(resp).await;
            assert!(msg.contains("Take over input"), "got: {msg}");
            assert!(
                !world.wt.join(".dux").exists(),
                "a refused pane drop must write nothing"
            );
        }

        #[tokio::test]
        async fn a_tree_drop_refreshes_the_agent_s_changed_files() {
            // The file is visible to git by design, so the Changes pane must
            // hear about it now rather than up to ten seconds later.
            let world = drop_world().await;
            let (generation, refreshes) = world.refreshes();
            assert_eq!(refreshes, Vec::<String>::new());

            let resp = world
                .app
                .clone()
                .oneshot(tree_drop("s1-slot", "notes.md", ""))
                .await
                .unwrap();
            assert_eq!(resp.status(), StatusCode::OK);

            let (generation_after, refreshes) = world.refreshes();
            assert!(generation_after > generation);
            assert_eq!(refreshes.len(), 1, "got {refreshes:?}");
            assert_eq!(
                std::fs::canonicalize(&refreshes[0]).unwrap(),
                std::fs::canonicalize(&world.wt).unwrap()
            );
        }

        #[tokio::test]
        async fn a_tree_drop_on_a_terminal_lands_at_its_pinned_root_not_where_the_shell_went() {
            // A terminal HAS a file tree now, and the tree was drawn from the
            // directory the terminal was spawned in. So the drop follows that
            // root and not the live shell, which is the exact opposite of what a
            // drop on the terminal's own pane does. The shell is walked
            // somewhere else first, so the two answers are visibly different.
            let world = drop_world().await;
            let terminal = world.create_terminal("/api/v1/projects/p1/terminals").await;
            world.cd(&terminal, &world.wt).await;

            let resp = world
                .app
                .clone()
                .oneshot(tree_drop(&terminal, "notes.md", ""))
                .await
                .unwrap();
            assert_eq!(resp.status(), StatusCode::OK, "{}", body_text(resp).await);

            assert_eq!(
                std::fs::read(world.root.join("notes.md")).unwrap(),
                b"bytes"
            );
            assert!(
                !world.wt.join("notes.md").exists(),
                "the drop followed the shell rather than the pinned root"
            );
        }

        #[tokio::test]
        async fn a_tree_drop_on_a_terminal_refreshes_nothing() {
            // A terminal root has no agent behind it, so there is no changes
            // pane to tell and nothing is broadcast. Silence is the answer, not
            // an omission.
            let world = drop_world().await;
            let terminal = world.create_terminal("/api/v1/projects/p1/terminals").await;
            let (generation, _) = world.refreshes();

            let resp = world
                .app
                .clone()
                .oneshot(tree_drop(&terminal, "notes.md", ""))
                .await
                .unwrap();
            assert_eq!(resp.status(), StatusCode::OK);

            let (generation_after, refreshes) = world.refreshes();
            assert_eq!(generation_after, generation);
            assert!(refreshes.is_empty(), "got {refreshes:?}");
        }

        #[tokio::test]
        async fn a_tree_drop_naming_nothing_at_all_is_still_not_found() {
            // The refusal did not go away, it narrowed: an id that names neither
            // an agent nor a terminal still has no tree to drop on.
            let world = drop_world().await;
            let resp = world
                .app
                .clone()
                .oneshot(tree_drop("nobody", "notes.md", ""))
                .await
                .unwrap();
            assert_eq!(resp.status(), StatusCode::NOT_FOUND);
            assert_eq!(
                header(&resp, dux_core::answer::REASON_HEADER),
                Some("unknown")
            );
            assert_eq!(
                header(&resp, dux_core::answer::SUBJECT_HEADER),
                Some("terminal")
            );
            let body = body_json(resp).await;
            assert!(
                body["segments"]
                    .as_array()
                    .is_some_and(|segs| segs.iter().any(|s| s["name"] == "nobody")),
                "the refusal has to name the id it was asked about, or a \
                 resolver bug about a LIVE pane reads as the truth about a \
                 missing one: {body}"
            );
        }
    }

    #[tokio::test]
    async fn the_permit_is_taken_before_the_body_is_read() {
        // The bug this guards is subtle: a permit taken INSIDE the handler still
        // serializes the work and still looks correct, but by then the body has
        // already been buffered in full, so the memory the cap exists to bound
        // was already spent. Asserting that two requests merely serialise would
        // pass with the permit in the wrong place.
        //
        // So the proof is about the BODY: one upload holds the only permit with
        // a body that never finishes, and a second request's body must not be
        // consumed at all while it waits.
        //
        // The second request must not START until the first genuinely holds the
        // permit, or the test is a scheduling race that would also pass if the
        // second simply had not been reached yet. The first request SAYS when it
        // is holding: its body reports the moment anything polls it, and the only
        // thing that polls it is the buffering step INSIDE the handler, which is
        // downstream of the permit layer. So a poll of the first body is proof
        // the permit was acquired, and the second request is only built after it.
        use std::sync::Arc;
        use std::sync::atomic::{AtomicBool, Ordering};

        let (_tmp, _wt, app) = router_with_limits(1024 * 1024, 1);

        // The first upload's body yields one chunk and then never completes, so
        // its handler stays parked inside the buffering step, holding the permit.
        let (holding_tx, holding_rx) = tokio::sync::oneshot::channel::<()>();
        let (blocker_tx, blocker_rx) = tokio::sync::oneshot::channel::<()>();
        let first_body = axum::body::Body::from_stream(futures_util::stream::once(async move {
            let _ = holding_tx.send(());
            let _ = blocker_rx.await;
            Ok::<_, std::io::Error>(axum::body::Bytes::from_static(b"never finishes"))
        }));
        let first = tokio::spawn(
            app.clone().oneshot(
                Request::builder()
                    .method("POST")
                    .uri("/api/v1/file-drop?pty=s1-slot&filename=slow.png")
                    .body(first_body)
                    .unwrap(),
            ),
        );
        holding_rx
            .await
            .expect("the first upload must reach its body, which means it holds the permit");

        // The second upload's body flags the instant anything polls it.
        let polled = Arc::new(AtomicBool::new(false));
        let flag = Arc::clone(&polled);
        let second_body = axum::body::Body::from_stream(futures_util::stream::once(async move {
            flag.store(true, Ordering::SeqCst);
            Ok::<_, std::io::Error>(axum::body::Bytes::from_static(b"second"))
        }));
        let second = tokio::spawn(
            app.oneshot(
                Request::builder()
                    .method("POST")
                    .uri("/api/v1/file-drop?pty=s1-slot&filename=second.png")
                    .body(second_body)
                    .unwrap(),
            ),
        );

        // Give both tasks every chance to run. Yielding rather than sleeping
        // keeps this deterministic and instant.
        for _ in 0..200 {
            tokio::task::yield_now().await;
        }
        assert!(
            !polled.load(Ordering::SeqCst),
            "the second upload's body was consumed while another upload held the \
             only permit, so the permit is being taken after the body is buffered \
             and bounds no memory at all"
        );

        // Release the first, and the second must then go through: the permit
        // gates, it does not reject.
        let _ = blocker_tx.send(());
        let first = first.await.unwrap().unwrap();
        assert_eq!(first.status(), StatusCode::OK);
        let second = second.await.unwrap().unwrap();
        assert_eq!(second.status(), StatusCode::OK);
        assert!(
            polled.load(Ordering::SeqCst),
            "the second upload should have run once the permit freed"
        );
    }

    /// A drop that never gets a slot is REFUSED, not queued forever, and it is
    /// refused after a wait a person would actually sit through.
    ///
    /// Same hold as the test above: the first upload's body yields a chunk and
    /// then parks, so its handler sits in the buffering step with the only
    /// permit. Here the blocker is simply never released. The clock is paused,
    /// so the runtime fast-forwards past the permit wait the moment every task
    /// is idle, which is what makes this instant rather than a 30-second test.
    ///
    /// Both halves of the bound are measured: asking only "did the call return"
    /// passes with `PERMIT_WAIT` set to 30 DAYS, in under two seconds, because a paused
    /// clock skips any finite duration just as cheaply. And deleting the timeout
    /// altogether makes the test HANG rather than fail, which in CI is a job
    /// timeout nobody reads rather than a red test.
    ///
    /// So the wait is measured on the virtual clock and bounded from both sides.
    /// The lower bound says the refusal came from `PERMIT_WAIT` and not from
    /// something else answering early; the upper bounds say the constant is
    /// still a number a human tolerates. `TOLERABLE_WAIT` doubles as the outer
    /// deadline, so an unbounded wait fails on an assertion instead of hanging.
    #[tokio::test(start_paused = true)]
    async fn an_upload_that_never_gets_a_slot_is_refused_rather_than_queued() {
        /// The longest a dropped file may sit with no answer before this is a
        /// defect regardless of what the code intended. A person who drops a
        /// file and sees nothing has given up well before a minute.
        const TOLERABLE_WAIT: std::time::Duration = std::time::Duration::from_secs(60);
        assert!(
            PERMIT_WAIT <= TOLERABLE_WAIT,
            "PERMIT_WAIT is {PERMIT_WAIT:?}, longer than the {TOLERABLE_WAIT:?} a \
             user will wait for a dropped file. A paused clock will skip any \
             duration you write here, so this bound is the only thing standing \
             between the constant and a wait nobody would sit through."
        );

        let (_tmp, _wt, app) = router_with_limits(1024 * 1024, 1);

        let (holding_tx, holding_rx) = tokio::sync::oneshot::channel::<()>();
        let (_blocker_tx, blocker_rx) = tokio::sync::oneshot::channel::<()>();
        let first_body = axum::body::Body::from_stream(futures_util::stream::once(async move {
            let _ = holding_tx.send(());
            let _ = blocker_rx.await;
            Ok::<_, std::io::Error>(axum::body::Bytes::from_static(b"never finishes"))
        }));
        let _first = tokio::spawn(
            app.clone().oneshot(
                Request::builder()
                    .method("POST")
                    .uri("/api/v1/file-drop?pty=s1-slot&filename=slow.png")
                    .body(first_body)
                    .unwrap(),
            ),
        );
        holding_rx
            .await
            .expect("the first upload must reach its body, which means it holds the permit");

        // The outer deadline is what turns "waits forever" into a failed
        // assertion. Without it, removing the timeout from the permit layer
        // parks this test until the harness or CI kills the job.
        let started = tokio::time::Instant::now();
        let second = tokio::time::timeout(
            TOLERABLE_WAIT,
            app.oneshot(drop_req(
                "pty=s1-slot&filename=second.png",
                b"second".to_vec(),
            )),
        )
        .await
        .expect(
            "the drop never answered within the tolerable wait: the permit wait is \
             either unbounded or far longer than a user will sit through",
        )
        .unwrap();
        let waited = started.elapsed();

        assert_eq!(
            second.status(),
            StatusCode::SERVICE_UNAVAILABLE,
            "a drop with no slot available must be refused once the wait expires, \
             not held open indefinitely"
        );
        assert_eq!(
            header(&second, dux_core::answer::REASON_HEADER),
            Some("at-capacity")
        );
        assert!(
            header(&second, "retry-after").is_some(),
            "at-capacity must carry Retry-After"
        );
        // Pin the refusal to PERMIT_WAIT itself. Virtual time, so this costs
        // nothing, but it still fails if the constant drifts or if the answer
        // came from somewhere other than the permit timeout.
        assert!(
            waited >= PERMIT_WAIT,
            "the drop was refused after {waited:?}, before PERMIT_WAIT ({PERMIT_WAIT:?}) \
             could have expired, so the refusal came from somewhere else"
        );
        assert!(
            waited < PERMIT_WAIT + std::time::Duration::from_secs(1),
            "the drop took {waited:?}, well past PERMIT_WAIT ({PERMIT_WAIT:?}): \
             something is waiting longer than the permit layer intends"
        );
        let body = body_json(second).await;
        assert_eq!(body["error"], "at-capacity");
        let msg = body["message"].as_str().unwrap();
        assert!(
            !msg.chars().next().unwrap().is_uppercase(),
            "at-capacity refusal must not start with a capital: {msg:?}"
        );
        assert!(
            !msg.contains("second.png"),
            "at-capacity refusal must not repeat the file name: {msg:?}"
        );
        assert!(
            msg.contains("Try the drop again"),
            "the refusal must tell the user what to do: {msg}"
        );
    }

    #[tokio::test]
    async fn a_drop_into_a_read_only_folder_answers_500_failed() {
        use std::os::unix::fs::PermissionsExt;

        if rustix::process::geteuid().is_root() {
            return;
        }
        let (_tmp, wt, app) = router();
        let locked = wt.join("locked");
        std::fs::create_dir(&locked).unwrap();
        std::fs::set_permissions(&locked, std::fs::Permissions::from_mode(0o555)).unwrap();

        let resp = app
            .oneshot(drop_req(
                "pty=s1-slot&filename=shot.png&dir=locked",
                b"png".to_vec(),
            ))
            .await
            .unwrap();
        std::fs::set_permissions(&locked, std::fs::Permissions::from_mode(0o755)).unwrap();

        assert_eq!(resp.status(), StatusCode::INTERNAL_SERVER_ERROR);
        assert_eq!(
            header(&resp, dux_core::answer::REASON_HEADER),
            Some("failed")
        );
        let body = body_json(resp).await;
        assert_eq!(body["error"], "failed");
        let msg = body["message"].as_str().unwrap();
        assert!(
            !msg.chars().next().unwrap().is_uppercase(),
            "drop refusal must not start with a capital: {msg:?}"
        );
        assert!(
            !msg.contains("shot.png"),
            "drop refusal must not repeat the dropped file name: {msg:?}"
        );
    }

    #[tokio::test]
    async fn a_drop_dir_io_failure_names_the_folder_as_a_chip_and_logs_its_path() {
        use std::os::unix::fs::PermissionsExt;

        if rustix::process::geteuid().is_root() {
            return;
        }
        let (_tmp, wt, app) = router();
        let blocked = wt.join("blocked");
        std::fs::create_dir(&blocked).unwrap();
        std::fs::set_permissions(&blocked, std::fs::Permissions::from_mode(0o000)).unwrap();
        let expected_chip = dux_core::home_path::shorten_home(&blocked);

        let resp = app
            .oneshot(drop_req(
                "pty=s1-slot&filename=shot.png&dir=blocked",
                b"png".to_vec(),
            ))
            .await
            .unwrap();
        std::fs::set_permissions(&blocked, std::fs::Permissions::from_mode(0o755)).unwrap();

        assert_eq!(resp.status(), StatusCode::INTERNAL_SERVER_ERROR);
        assert_eq!(
            header(&resp, dux_core::answer::REASON_HEADER),
            Some("failed")
        );
        let body = body_json(resp).await;
        assert_eq!(body["error"], "failed");
        assert!(
            body["segments"]
                .as_array()
                .is_some_and(|segs| segs.iter().any(|s| s["name"] == expected_chip)),
            "folder open failure must name {expected_chip} as a chip: {body}"
        );
    }

    #[tokio::test]
    async fn a_malformed_drop_query_answers_400_invalid() {
        let (_tmp, _wt, app) = router();
        let resp = app
            .oneshot(drop_req(
                "pty=s1-slot&filename=shot.png&conn=abc",
                b"x".to_vec(),
            ))
            .await
            .unwrap();
        assert_eq!(resp.status(), StatusCode::BAD_REQUEST);
        assert_eq!(
            header(&resp, dux_core::answer::REASON_HEADER),
            Some("invalid")
        );
        assert_eq!(body_json(resp).await["error"], "invalid");
    }

    #[tokio::test]
    async fn a_tree_drop_dir_too_long_for_disk_answers_400_invalid_with_dir_field() {
        let (_tmp, _wt, app) = router();
        let too_long = "a".repeat(300);
        let resp = app
            .oneshot(drop_req(
                &format!("pty=s1-slot&filename=shot.png&dir={too_long}"),
                b"png".to_vec(),
            ))
            .await
            .unwrap();
        assert_eq!(resp.status(), StatusCode::BAD_REQUEST);
        assert_eq!(
            header(&resp, dux_core::answer::REASON_HEADER),
            Some("invalid")
        );
        assert_eq!(
            header(&resp, dux_core::client::stated::FIELD_HEADER),
            Some("dir")
        );
        assert_eq!(body_json(resp).await["error"], "invalid");
    }

    /// Sends a full HTTP/1.1 POST with a large body over a real loopback TCP socket,
    /// writing the whole body before reading the response — the pattern that hits
    /// EPIPE / ECONNRESET when the server replies and closes without draining.
    async fn post_large_body_over_tcp(
        addr: std::net::SocketAddr,
        uri: &str,
        body_len: usize,
    ) -> (u16, String, serde_json::Value) {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};

        let mut stream = tokio::net::TcpStream::connect(addr).await.unwrap();
        let head = format!(
            "POST {uri} HTTP/1.1\r\nHost: 127.0.0.1\r\nContent-Length: {body_len}\r\nConnection: \
             close\r\n\r\n"
        );
        stream.write_all(head.as_bytes()).await.unwrap();
        let chunk = vec![b'x'; 64 * 1024];
        let mut remaining = body_len;
        while remaining > 0 {
            let n = remaining.min(chunk.len());
            stream
                .write_all(&chunk[..n])
                .await
                .expect("client must be able to finish writing the body without a socket reset");
            remaining -= n;
        }
        stream.flush().await.unwrap();
        let mut raw = Vec::new();
        stream.read_to_end(&mut raw).await.unwrap();
        let text = String::from_utf8(raw).unwrap();
        let (headers, body) = text
            .split_once("\r\n\r\n")
            .expect("response must have HTTP headers and body");
        let status: u16 = headers
            .lines()
            .next()
            .unwrap()
            .split_whitespace()
            .nth(1)
            .unwrap()
            .parse()
            .unwrap();
        let json: serde_json::Value = serde_json::from_str(body).unwrap();
        (status, headers.to_ascii_lowercase(), json)
    }

    #[tokio::test]
    async fn a_declared_oversize_drop_answers_413_without_reading_the_body() {
        use futures_util::StreamExt;
        use std::sync::Arc;
        use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};

        let (_tmp, _wt, app) = router_with_limits(16, 4);

        let polled = Arc::new(AtomicBool::new(false));
        let flag = Arc::clone(&polled);
        let body = axum::body::Body::from_stream(futures_util::stream::once(async move {
            flag.store(true, Ordering::SeqCst);
            Ok::<_, std::io::Error>(axum::body::Bytes::from_static(&[b'x'; 100]))
        }));
        let resp = app
            .clone()
            .oneshot(
                Request::builder()
                    .method("POST")
                    .uri("/api/v1/file-drop?pty=s1-slot&filename=big.png")
                    .header(axum::http::header::CONTENT_LENGTH, "100")
                    .body(body)
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(resp.status(), StatusCode::PAYLOAD_TOO_LARGE);
        assert_eq!(
            header(&resp, dux_core::answer::REASON_HEADER),
            Some("too-large")
        );
        assert_eq!(body_json(resp).await["error"], "too-large");
        assert!(
            !polled.load(Ordering::SeqCst),
            "a declared oversize drop must answer 413 without reading the body"
        );

        // Without Content-Length, streaming past max_bytes must stop at once rather than draining further.
        let bytes_read = Arc::new(AtomicUsize::new(0));
        let counter = Arc::clone(&bytes_read);
        let chunks = futures_util::stream::iter(0..64).map(move |_| {
            counter.fetch_add(16, Ordering::SeqCst);
            Ok::<_, std::io::Error>(axum::body::Bytes::from_static(&[b'x'; 16]))
        });
        let resp = app
            .oneshot(
                Request::builder()
                    .method("POST")
                    .uri("/api/v1/file-drop?pty=s1-slot&filename=big.png")
                    .body(axum::body::Body::from_stream(chunks))
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(resp.status(), StatusCode::PAYLOAD_TOO_LARGE);
        assert_eq!(
            header(&resp, dux_core::answer::REASON_HEADER),
            Some("too-large")
        );
        assert!(
            bytes_read.load(Ordering::SeqCst) <= 32,
            "streaming past max_bytes must stop immediately, read {} bytes",
            bytes_read.load(Ordering::SeqCst)
        );
    }

    #[tokio::test]
    async fn draining_a_refused_drop_is_capped_at_file_drop_max_bytes() {
        use futures_util::StreamExt;
        use std::sync::Arc;
        use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};

        let (_tmp, _wt, app) = router_with_limits(1024, 4);

        // Chunked body on an early refusal stops once file_drop_max_bytes is exceeded.
        let bytes_read = Arc::new(AtomicUsize::new(0));
        let counter = Arc::clone(&bytes_read);
        let chunks = futures_util::stream::iter(0..64).map(move |_| {
            counter.fetch_add(512, Ordering::SeqCst);
            Ok::<_, std::io::Error>(axum::body::Bytes::from_static(&[b'x'; 512]))
        });
        let resp = app
            .clone()
            .oneshot(
                Request::builder()
                    .method("POST")
                    .uri("/api/v1/file-drop?pty=s1-slot&filename=shot.png&conn=abc")
                    .body(axum::body::Body::from_stream(chunks))
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(resp.status(), StatusCode::BAD_REQUEST);
        assert_eq!(
            header(&resp, dux_core::answer::REASON_HEADER),
            Some("invalid")
        );
        assert!(
            bytes_read.load(Ordering::SeqCst) <= 1024 + 512,
            "drain must stop at file_drop_max_bytes (1024), not a larger built-in cap; read {} bytes",
            bytes_read.load(Ordering::SeqCst)
        );

        // Declared size over file_drop_max_bytes on an early refusal reads nothing at all.
        let polled = Arc::new(AtomicBool::new(false));
        let flag = Arc::clone(&polled);
        let body = axum::body::Body::from_stream(futures_util::stream::once(async move {
            flag.store(true, Ordering::SeqCst);
            Ok::<_, std::io::Error>(axum::body::Bytes::from_static(&[b'x'; 512]))
        }));
        let resp = app
            .oneshot(
                Request::builder()
                    .method("POST")
                    .uri("/api/v1/file-drop?pty=nobody&filename=shot.png")
                    .header(axum::http::header::CONTENT_LENGTH, "4096")
                    .body(body)
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(resp.status(), StatusCode::NOT_FOUND);
        assert_eq!(
            header(&resp, dux_core::answer::REASON_HEADER),
            Some("unknown")
        );
        assert_eq!(
            header(&resp, dux_core::answer::SUBJECT_HEADER),
            Some("terminal")
        );
        assert!(
            !polled.load(Ordering::SeqCst),
            "an early refusal whose declared body exceeds file_drop_max_bytes must read nothing"
        );
    }

    /// The clock starts when the drain reads its first byte, not when the request is sent:
    /// the pane lookup before it is answered by the engine's own thread, and while the
    /// paused clock waits on that thread it jumps to the next timer.
    #[tokio::test(start_paused = true)]
    async fn draining_a_refused_drop_stops_when_the_time_limit_expires() {
        let (_tmp, _wt, app) = router_with_limits(1024, 4);
        let (_hold_tx, hold_rx) = tokio::sync::oneshot::channel::<()>();
        let (draining_tx, draining_rx) = tokio::sync::oneshot::channel::<()>();
        let stream = futures_util::stream::unfold(
            (Some(draining_tx), Some(hold_rx)),
            |(draining, rx)| async move {
                if let Some(draining) = draining {
                    let _ = draining.send(());
                    Some((
                        Ok::<_, std::io::Error>(axum::body::Bytes::from_static(b"x")),
                        (None, rx),
                    ))
                } else {
                    if let Some(rx) = rx {
                        let _ = rx.await;
                    }
                    None
                }
            },
        );
        let request = tokio::spawn(
            app.oneshot(
                Request::builder()
                    .method("POST")
                    .uri("/api/v1/file-drop?pty=nobody&filename=shot.png")
                    .body(axum::body::Body::from_stream(stream))
                    .unwrap(),
            ),
        );
        draining_rx
            .await
            .expect("the refused drop must begin draining its body");
        let started = tokio::time::Instant::now();
        let resp = tokio::time::timeout(PERMIT_WAIT + std::time::Duration::from_secs(5), request)
            .await
            .expect("draining a stalled refused drop must stop at PERMIT_WAIT")
            .unwrap()
            .unwrap();
        let waited = started.elapsed();

        assert_eq!(resp.status(), StatusCode::NOT_FOUND);
        assert_eq!(
            header(&resp, dux_core::answer::REASON_HEADER),
            Some("unknown")
        );
        assert_eq!(
            header(&resp, dux_core::answer::SUBJECT_HEADER),
            Some("terminal")
        );
        assert!(
            waited >= PERMIT_WAIT && waited < PERMIT_WAIT + std::time::Duration::from_secs(1),
            "drain timeout must match PERMIT_WAIT ({PERMIT_WAIT:?}), waited {waited:?}"
        );
    }

    #[tokio::test(start_paused = true)]
    async fn draining_refused_drops_respects_file_drop_max_concurrency() {
        use std::sync::Arc;
        use std::sync::atomic::{AtomicBool, Ordering};

        let (_tmp, _wt, app) = router_with_limits(1024, 1);

        // First request is refused early and parks while draining, occupying the single slot.
        let (draining_tx, draining_rx) = tokio::sync::oneshot::channel::<()>();
        let (_blocker_tx, blocker_rx) = tokio::sync::oneshot::channel::<()>();
        let first_body = axum::body::Body::from_stream(futures_util::stream::once(async move {
            let _ = draining_tx.send(());
            let _ = blocker_rx.await;
            Ok::<_, std::io::Error>(axum::body::Bytes::from_static(b"first"))
        }));
        let _first = tokio::spawn(
            app.clone().oneshot(
                Request::builder()
                    .method("POST")
                    .uri("/api/v1/file-drop?pty=nobody&filename=first.png")
                    .body(first_body)
                    .unwrap(),
            ),
        );
        draining_rx
            .await
            .expect("the first refused drop must begin draining while holding the permit");

        // Second request must neither drain concurrently nor drain after its permit wait expires.
        let second_polled = Arc::new(AtomicBool::new(false));
        let flag = Arc::clone(&second_polled);
        let second_body = axum::body::Body::from_stream(futures_util::stream::once(async move {
            flag.store(true, Ordering::SeqCst);
            Ok::<_, std::io::Error>(axum::body::Bytes::from_static(b"second"))
        }));
        let second = tokio::time::timeout(
            PERMIT_WAIT + std::time::Duration::from_secs(5),
            app.oneshot(
                Request::builder()
                    .method("POST")
                    .uri("/api/v1/file-drop?pty=nobody&filename=second.png")
                    .body(second_body)
                    .unwrap(),
            ),
        )
        .await
        .expect("the second drop must time out at PERMIT_WAIT")
        .unwrap();

        assert_eq!(second.status(), StatusCode::SERVICE_UNAVAILABLE);
        assert_eq!(
            header(&second, dux_core::answer::REASON_HEADER),
            Some("at-capacity")
        );
        assert!(header(&second, "retry-after").is_some());
        assert!(
            !second_polled.load(Ordering::SeqCst),
            "a drop refused for capacity holds no permit and must read nothing"
        );
    }

    #[tokio::test]
    async fn early_refusals_over_tcp_drain_a_body_larger_than_socket_buffers() {
        // 16 MiB is larger than loopback TCP send+recv buffers on Linux and macOS, so
        // answering without draining resets the socket before the client finishes writing.
        const LARGE_BODY: usize = 16 * 1024 * 1024;

        let (_tmp, _wt, app) = router_with_limits(LARGE_BODY, 1);
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        tokio::spawn(async move {
            axum::serve(listener, app).await.unwrap();
        });

        // 1. Malformed query (DuxQuery rejection before the handler body runs).
        let (status, headers, body) = post_large_body_over_tcp(
            addr,
            "/api/v1/file-drop?pty=s1-slot&filename=shot.png&conn=abc",
            LARGE_BODY,
        )
        .await;
        assert_eq!(status, 400);
        assert!(headers.contains("x-dux-reason: invalid"), "{headers}");
        assert_eq!(body["error"], "invalid");

        // 2. Unknown pane refusal (drop_pty rejection within file_drop_max_bytes).
        let (status, headers, body) = post_large_body_over_tcp(
            addr,
            "/api/v1/file-drop?pty=nobody&filename=shot.png",
            LARGE_BODY,
        )
        .await;
        assert_eq!(status, 404);
        assert!(headers.contains("x-dux-reason: unknown"), "{headers}");
        assert!(headers.contains("x-dux-subject: terminal"), "{headers}");
        assert_eq!(body["error"], "unknown");
    }

    fn assert_drop_clause(label: &str, msg: &str) {
        let first = msg
            .chars()
            .next()
            .unwrap_or_else(|| panic!("{label}: empty message"));
        assert!(
            !first.is_uppercase(),
            "{label}: starts with a capital letter mid-sentence: {msg:?}"
        );
        assert!(
            !msg.contains("shot.png"),
            "{label}: names the dropped file a second time: {msg:?}"
        );
    }

    async fn extract_drop_message(resp: Response) -> String {
        let text = body_text(resp).await;
        serde_json::from_str::<serde_json::Value>(&text)
            .ok()
            .and_then(|v| v["message"].as_str().map(str::to_string))
            .unwrap_or(text)
    }

    /// The names `body` carries as chips, in order.
    fn drop_name_chips(body: &serde_json::Value) -> Vec<String> {
        body["segments"]
            .as_array()
            .map_or_else(Vec::new, |segments| {
                segments
                    .iter()
                    .filter_map(|segment| segment["name"].as_str().map(str::to_string))
                    .collect()
            })
    }

    async fn assert_route_drop_refusals_are_clauses() {
        let (_tmp, _wt, off_app) = router_with_limits(0, 4);
        let resp = off_app
            .oneshot(drop_req("pty=s1-slot&filename=shot.png", b"x".to_vec()))
            .await
            .unwrap();
        assert_drop_clause("switched off", &extract_drop_message(resp).await);

        let (_tmp, _wt, small_app) = router_with_limits(4, 4);
        let resp = small_app
            .oneshot(drop_req(
                "pty=s1-slot&filename=shot.png",
                b"0123456789".to_vec(),
            ))
            .await
            .unwrap();
        assert_drop_clause("too large", &extract_drop_message(resp).await);

        let world = drop_world().await;
        world.state.give_input_to("s1-slot", 7);
        for (label, query) in [
            ("held elsewhere", "pty=s1-slot&filename=shot.png&conn=99"),
            ("unknown pane", "pty=nobody&filename=shot.png"),
            ("malformed query", "pty=s1-slot&filename=shot.png&conn=abc"),
        ] {
            let resp = world
                .app
                .clone()
                .oneshot(drop_req(query, b"x".to_vec()))
                .await
                .unwrap();
            assert_drop_clause(label, &extract_drop_message(resp).await);
        }

        let broken = axum::body::Body::from_stream(futures_util::stream::once(async {
            Err::<axum::body::Bytes, _>(std::io::Error::other("reset"))
        }));
        let resp = world
            .app
            .clone()
            .oneshot(
                Request::builder()
                    .method("POST")
                    .uri("/api/v1/file-drop?pty=s1-slot&filename=shot.png")
                    .body(broken)
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_drop_clause("incomplete body", &extract_drop_message(resp).await);

        std::os::unix::fs::symlink("/tmp/other", world.wt.join("shot.png")).unwrap();
        let resp = world
            .app
            .clone()
            .oneshot(drop_req(
                "pty=s1-slot&filename=shot.png&dir=",
                b"x".to_vec(),
            ))
            .await
            .unwrap();
        assert_drop_clause("symlink at same name", &extract_drop_message(resp).await);
    }

    async fn assert_dir_drop_refusals_are_clauses() {
        let dir_cases: Vec<(&str, DropDirError)> = vec![
            (
                "dir io",
                DropDirError::Io {
                    folder: Some(std::path::PathBuf::from("/tmp/blocked")),
                    err: std::io::Error::new(std::io::ErrorKind::PermissionDenied, "denied"),
                },
            ),
            (
                "dir create",
                DropDirError::Create {
                    folder: std::path::PathBuf::from("/tmp/blocked/uploads"),
                    err: std::io::Error::new(std::io::ErrorKind::InvalidFilename, "too long"),
                },
            ),
            (
                "dir unreportable",
                DropDirError::Unreportable(dux_core::file_drop::UnreportablePath::NotUtf8),
            ),
            (
                "dir upload blocked",
                DropDirError::UploadPathBlocked {
                    component: ".dux".to_string(),
                },
            ),
            (
                "dir traversal",
                DropDirError::TreeDirRefused(TreeDirError::Traversal),
            ),
            (
                "dir git",
                DropDirError::TreeDirRefused(TreeDirError::GitDirectory),
            ),
            (
                "dir tree blocked",
                DropDirError::TreePathBlocked {
                    component: "README.md".to_string(),
                },
            ),
            (
                "dir tree missing",
                DropDirError::TreeDirMissing {
                    component: "assets".to_string(),
                },
            ),
            ("dir tree vanished", DropDirError::TreeDirVanished),
            ("dir mount ns", DropDirError::ForeignMountNamespace),
            ("dir fg unreadable", DropDirError::ForegroundGroupUnreadable),
        ];
        for (label, err) in dir_cases {
            let msg =
                extract_drop_message(drop_dir_error_answer(&err, Some("dir")).into_response())
                    .await;
            assert_drop_clause(label, &msg);
        }
    }

    async fn assert_save_and_blocking_drop_refusals_are_clauses() {
        let save_cases: Vec<(&str, DropSaveError)> = vec![
            ("name empty", DropSaveError::Name(DropNameError::Empty)),
            ("name dot", DropSaveError::Name(DropNameError::DotSegment)),
            ("name sep", DropSaveError::Name(DropNameError::Separator)),
            ("name nul", DropSaveError::Name(DropNameError::NullByte)),
            ("name ctrl", DropSaveError::Name(DropNameError::Control)),
            (
                "name long",
                DropSaveError::Name(DropNameError::TooLong { limit: 255 }),
            ),
            (
                "symlink same",
                DropSaveError::Symlink {
                    name: "shot.png".to_string(),
                },
            ),
            (
                "symlink candidate",
                DropSaveError::Symlink {
                    name: "shot-20261207-1.png".to_string(),
                },
            ),
            ("no usable name", DropSaveError::NoUsableName),
            (
                "save io",
                DropSaveError::Io(std::io::Error::new(
                    std::io::ErrorKind::PermissionDenied,
                    "permission denied",
                )),
            ),
        ];
        for (label, err) in save_cases {
            let msg =
                extract_drop_message(drop_save_error_answer(&err, "shot.png").into_response())
                    .await;
            assert_drop_clause(label, &msg);
        }

        let blocking_cases = vec![
            (
                "blocking driven",
                DropBlockingError::Driven(dux_core::engine::RowDriven {
                    row: dux_core::pty_owners::RowKey::Agent("s1".to_string()),
                    driver: Some("Firefox on Linux".to_string()),
                    reach: dux_core::engine::Reach::Inside("s1".to_string()),
                }),
            ),
            (
                "blocking held removal",
                DropBlockingError::Held(dux_core::worktree_ops::HoldRefused {
                    path: std::path::PathBuf::from("/tmp/wt"),
                    by: None,
                }),
            ),
            (
                "blocking held editor",
                DropBlockingError::Held(dux_core::worktree_ops::HoldRefused {
                    path: std::path::PathBuf::from("/tmp/wt"),
                    by: Some("an editor delete or move"),
                }),
            ),
        ];
        for (label, err) in blocking_cases {
            let msg = extract_drop_message(unsaved_drop_response(&err, None, "shot.png")).await;
            assert_drop_clause(label, &msg);
        }
    }

    #[tokio::test]
    async fn every_drop_refusal_reads_as_a_clause_and_never_repeats_the_filename() {
        assert_route_drop_refusals_are_clauses().await;
        assert_dir_drop_refusals_are_clauses().await;
        assert_save_and_blocking_drop_refusals_are_clauses().await;
    }

    #[tokio::test]
    async fn draining_a_refused_drop_when_switched_off_uses_a_small_fixed_cap() {
        use futures_util::StreamExt;
        use std::sync::Arc;
        use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};

        let (_tmp, _wt, app) = router_with_limits(0, 4);

        // Streamed upload when file drop is off must stop well short of the stream size
        // (and nowhere near the 100 MiB default).
        let bytes_read = Arc::new(AtomicUsize::new(0));
        let counter = Arc::clone(&bytes_read);
        let chunks = futures_util::stream::iter(0..64).map(move |_| {
            counter.fetch_add(4096, Ordering::SeqCst);
            Ok::<_, std::io::Error>(axum::body::Bytes::from_static(&[b'x'; 4096]))
        });
        let resp = app
            .clone()
            .oneshot(
                Request::builder()
                    .method("POST")
                    .uri("/api/v1/file-drop?pty=s1-slot&filename=shot.png")
                    .body(axum::body::Body::from_stream(chunks))
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(resp.status(), StatusCode::UNPROCESSABLE_ENTITY);
        assert_eq!(
            header(&resp, dux_core::answer::REASON_HEADER),
            Some("refused")
        );
        let read = bytes_read.load(Ordering::SeqCst);
        assert!(
            read <= 16 * 1024 + 4096,
            "switched-off drain must stay within a small fixed cap, not 100 MiB; read {read} bytes"
        );

        // Declared large body when file drop is off must not be polled at all.
        let polled = Arc::new(AtomicBool::new(false));
        let flag = Arc::clone(&polled);
        let body = axum::body::Body::from_stream(futures_util::stream::once(async move {
            flag.store(true, Ordering::SeqCst);
            Ok::<_, std::io::Error>(axum::body::Bytes::from_static(&[b'x'; 512]))
        }));
        let resp = app
            .oneshot(
                Request::builder()
                    .method("POST")
                    .uri("/api/v1/file-drop?pty=s1-slot&filename=shot.png")
                    .header(axum::http::header::CONTENT_LENGTH, "1048576")
                    .body(body)
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(resp.status(), StatusCode::UNPROCESSABLE_ENTITY);
        assert_eq!(
            header(&resp, dux_core::answer::REASON_HEADER),
            Some("refused")
        );
        assert!(
            !polled.load(Ordering::SeqCst),
            "switched-off refusal with a 1 MiB Content-Length must read nothing"
        );
    }

    #[tokio::test]
    async fn a_device_driven_drop_refusal_reads_as_a_clause() {
        let world = drop_world().await;
        let driver_page =
            dux_core::pty_owners::PageId::parse("11111111-1111-4111-8111-111111111111").unwrap();
        let pty_conn = 42u64;
        world
            .handle
            .attachments()
            .attach_terminal(
                None,
                "driver-conn",
                dux_core::attachments::ConnectionFacts {
                    surface: dux_core::attachments::Surface::Browser,
                    device: Some("Safari on macOS".to_string()),
                    address: None,
                    verified: true,
                    events: false,
                    browser: None,
                },
                dux_core::attachments::Target {
                    kind: dux_core::attachments::TargetKind::Tab,
                    id: "s1-slot".to_string(),
                    agent: Some("s1".to_string()),
                },
                dux_core::attachments::TerminalSocket {
                    heard: dux_core::attachments::Heard::now(),
                    pty_conn,
                    page: Some(driver_page),
                },
            )
            .unwrap();
        world.state.drive_row(
            "s1-slot",
            dux_core::pty_owners::RowKey::Agent("s1".to_string()),
            pty_conn,
            "Safari on macOS",
        );

        let resp = world
            .app
            .clone()
            .oneshot(drop_req("pty=s1-slot&filename=shot.png", b"x".to_vec()))
            .await
            .unwrap();
        assert_eq!(resp.status(), StatusCode::LOCKED);
        assert_eq!(
            header(&resp, dux_core::answer::REASON_HEADER),
            Some("driven")
        );
        let body = body_json(resp).await;
        let msg = body["message"].as_str().expect("the sentence").to_string();
        assert_eq!(body["error"], "driven");
        assert!(msg.contains("Safari on macOS"), "got: {msg}");
        assert_drop_clause("device-driven drop", &msg);
        assert_eq!(drop_name_chips(&body), vec!["Safari on macOS"], "{body}");
    }

    /// The file-drop route's courtesy check. It is NOT the protection (the
    /// socket's own write gate is), so its only job is turning "your file was
    /// saved and then silently not pasted" into a refusal a viewer can act on.
    /// It must therefore match `may_write`'s answer exactly, including the case
    /// that is easy to get backwards: an UNOWNED pty is not denied, because the
    /// first write claims it.
    #[tokio::test]
    async fn the_file_drop_courtesy_check_matches_the_real_write_gate() {
        let world = drop_world().await;
        let owners = world.handle.pty_input_owners();
        let pty = "term-1";
        let driver = owners.next_conn_id();
        let viewer = owners.next_conn_id();

        let denied = |conn: u64| world.state.input_held_elsewhere(pty, conn).is_some();

        assert!(
            !denied(viewer),
            "an unowned pty must not be denied: the first write claims it, which \
             is exactly what may_write does"
        );

        world.state.give_input_to(pty, driver);
        assert!(!denied(driver), "the owner is never denied");
        assert!(
            denied(viewer),
            "a viewer whose device is not driving must be told before a file is \
             written, not after"
        );

        let _ = owners.release(pty, driver);
        assert!(
            !denied(viewer),
            "once the driver disconnects the pty is unowned again"
        );
    }

    /// A drop from a browser that names its connection, onto a terminal whose
    /// input another device holds, is answered with the one driven body, naming
    /// that device as a chip when it said which it is.
    #[tokio::test]
    async fn a_drop_onto_a_terminal_held_elsewhere_names_the_holder_in_the_driven_body() {
        let world = drop_world().await;
        world.state.drive_row(
            "s1-slot",
            dux_core::pty_owners::RowKey::Agent("s1".to_string()),
            42,
            "Mozilla/5.0 (Macintosh; Intel Mac OS X 10_15_7) AppleWebKit/605.1.15 \
             (KHTML, like Gecko) Version/17.1 Safari/605.1.15",
        );
        let resp = world
            .app
            .clone()
            .oneshot(drop_req(
                "pty=s1-slot&filename=shot.png&conn=99",
                b"x".to_vec(),
            ))
            .await
            .unwrap();
        assert_eq!(resp.status(), StatusCode::LOCKED);
        assert_eq!(
            header(&resp, dux_core::answer::REASON_HEADER),
            Some("driven")
        );
        let body = body_json(resp).await;
        assert_eq!(body["error"], "driven", "{body}");
        let msg = body["message"].as_str().expect("the sentence").to_string();
        assert_drop_clause("held by a named device", &msg);
        assert!(msg.contains("Take over input"), "got: {msg}");
        assert_eq!(drop_name_chips(&body), vec!["Safari on macOS"], "{body}");

        let world = drop_world().await;
        world.state.drive_row(
            "s1-slot",
            dux_core::pty_owners::RowKey::Agent("s1".to_string()),
            7,
            "   ",
        );
        let resp = world
            .app
            .clone()
            .oneshot(drop_req(
                "pty=s1-slot&filename=shot.png&conn=99",
                b"x".to_vec(),
            ))
            .await
            .unwrap();
        assert_eq!(resp.status(), StatusCode::LOCKED);
        let body = body_json(resp).await;
        assert_eq!(body["error"], "driven", "{body}");
        let msg = body["message"].as_str().expect("the sentence").to_string();
        assert!(msg.starts_with("another device is driving"), "got: {msg}");
        assert!(drop_name_chips(&body).is_empty(), "{body}");
    }

    /// A drop into a terminal standing in the folder of an agent another device
    /// drives is refused with the engine's sentence, its agent and driver as chips.
    #[tokio::test]
    async fn a_drop_inside_a_driven_agents_folder_names_the_agent_and_the_driver_as_chips() {
        let world = drop_world().await;
        let terminal = world.create_terminal("/api/v1/terminals").await;
        world.cd(&terminal, &world.wt.clone()).await;
        let driver_page =
            dux_core::pty_owners::PageId::parse("11111111-1111-4111-8111-111111111111").unwrap();
        let pty_conn = 42u64;
        world
            .handle
            .attachments()
            .attach_terminal(
                None,
                "driver-conn",
                dux_core::attachments::ConnectionFacts {
                    surface: dux_core::attachments::Surface::Browser,
                    device: Some("Safari on macOS".to_string()),
                    address: None,
                    verified: true,
                    events: false,
                    browser: None,
                },
                dux_core::attachments::Target {
                    kind: dux_core::attachments::TargetKind::Tab,
                    id: "s1-slot".to_string(),
                    agent: Some("s1".to_string()),
                },
                dux_core::attachments::TerminalSocket {
                    heard: dux_core::attachments::Heard::now(),
                    pty_conn,
                    page: Some(driver_page),
                },
            )
            .unwrap();
        world.state.drive_row(
            "s1-slot",
            dux_core::pty_owners::RowKey::Agent("s1".to_string()),
            pty_conn,
            "Safari on macOS",
        );

        let resp = world.drop_on(&terminal, "shot.png").await;
        assert_eq!(resp.status(), StatusCode::LOCKED);
        assert_eq!(
            header(&resp, dux_core::answer::REASON_HEADER),
            Some("driven")
        );
        let body = body_json(resp).await;
        let msg = body["message"].as_str().expect("the sentence").to_string();
        assert_eq!(body["error"], "driven");
        assert_drop_clause("driven-folder drop", &msg);
        assert_eq!(
            drop_name_chips(&body),
            vec!["feat", "Safari on macOS"],
            "{body}"
        );
    }
}
