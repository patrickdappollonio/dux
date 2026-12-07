//! `GET /api/v1/sessions/:id/changes`: a session's changed files, backed by
//! [`crate::changes::ChangesService`]; and
//! `GET /api/v1/sessions/:id/changes/children`: one level of a folded folder.
//!
//! The 200 body is not `dux_core::viewmodel::ChangedFilesView`, which carries a
//! global watched session id and has no `rev`.

use axum::{
    Json, Router,
    extract::{Path, State},
    http::{StatusCode, header},
    response::{IntoResponse, Response},
    routing::{get, post},
};
use serde::{Deserialize, Serialize};

use dux_core::answer::{Reason, Subject};
use dux_core::engine::RowChange;
use dux_core::plain_folder::{PlainFolderDeleteError, PlainFolderListError};
use dux_core::prose::Prose;
use dux_core::viewmodel::ChangedFileView;

use crate::answer::Answer;
use crate::changes::GitError;
use crate::git_routes::{Landing, refresh_changed_files_now, refuse_landing, resolve_worktree};
use crate::rest_common::{DuxJson, DuxQuery, blocking_failed, id_within_bound, unknown_session};
use crate::server::AppState;

/// `Retry-After` seconds returned with a 409 so a client backs off before
/// refetching during a transient git lock or rebase.
const RETRY_AFTER_SECS: u64 = 2;

/// The 409 body when the changed files cannot be read: it names what dux cannot
/// do and leaves git's text to dux.log, where every failed read is written.
const CHANGES_UNREADABLE: &str = "dux cannot list the changed files for this agent right now. \
                                  Try again in a moment; the details are in dux.log.";

/// The dedicated 200 body. Distinct from `ChangedFilesView` (no global
/// `watched_session_id`; carries `rev`). The per-file [`ChangedFileView`] is reused.
#[derive(Serialize)]
struct ChangesResponseBody {
    rev: u64,
    staged: Vec<ChangedFileView>,
    unstaged: Vec<ChangedFileView>,
}

/// The changed-files read routes and plain-folder discard route.
pub fn routes() -> Router<AppState> {
    Router::new()
        .route("/api/v1/sessions/{id}/changes", get(get_changes))
        .route("/api/v1/sessions/{id}/changes/children", get(get_children))
        .route(
            "/api/v1/sessions/{id}/changes/discard",
            post(discard_plain_folder_entry),
        )
}

/// Request body for discarding (permanently deleting) a file or folder in a
/// dux-created standalone folder that has no git repository.
#[derive(Deserialize)]
struct PlainDiscardOp {
    path: String,
}

/// Which folder to list, and on which side of the listing.
#[derive(Deserialize)]
struct ChildrenQuery {
    dir: String,
    side: String,
}

/// One level of a folded folder, in the listing's own row shape.
#[derive(Serialize)]
struct ChildrenResponseBody {
    dir: String,
    side: &'static str,
    children: Vec<ChangedFileView>,
}

/// Why a folder may not be listed, in words for the browser.
enum ChildrenError {
    Refused(String),
    Git(String),
}

/// The children of `dir` on `side`, refusing anything the listing does not show as
/// a folder: the path must be plain, and nothing may be read through a symlink.
fn list_children(
    worktree: &std::path::Path,
    dir: &str,
    side: dux_core::git::ChangesSide,
    listing: Option<(
        Vec<dux_core::model::ChangedFile>,
        Vec<dux_core::model::ChangedFile>,
    )>,
) -> Result<Vec<dux_core::model::ChangedFile>, ChildrenError> {
    use dux_core::git::{ChangesSide, changed_dir_children, rows_answering};
    if dir.is_empty() || !dux_core::model::is_lexically_normal_path(dir) {
        return Err(ChildrenError::Refused(format!(
            "\"{dir}\" is not a plain path inside the worktree"
        )));
    }
    // What is at the path, not followed through a link. A refusal names a
    // directory with its trailing slash and anything else as it is.
    let on_disk = std::fs::symlink_metadata(worktree.join(dir)).ok();
    let is_dir = on_disk
        .as_ref()
        .is_some_and(|meta| meta.file_type().is_dir());
    let is_symlink = on_disk
        .as_ref()
        .is_some_and(|meta| meta.file_type().is_symlink());
    let shown = if is_dir {
        format!("{dir}/")
    } else {
        dir.to_string()
    };
    let refused = |why: &str| ChildrenError::Refused(format!("\"{shown}\" {why}"));
    // The listing the pane shows (the service's cache), or a fresh read in the
    // worktree's lane when nothing is cached; a folder inside a folded one is asked of git.
    let (staged, unstaged) = match listing {
        Some(listing) => listing,
        None => dux_core::changes_lane::request_changed_files(worktree)
            .map_err(|e| ChildrenError::Git(format!("{e:#}")))?,
    };
    let files = match side {
        ChangesSide::Staged => &staged,
        ChangesSide::Unstaged => &unstaged,
    };
    let listed = match dux_core::model::listing_row_for(files, dir) {
        Some(row) if row.path == dir => row.is_expandable(),
        Some(_) => rows_answering(worktree, files, side, &[dir.to_string()])
            .map_err(|e| ChildrenError::Git(format!("{e:#}")))?
            .contains(dir),
        None => false,
    };
    if !listed {
        return Err(refused(
            "is not a folder the changes list shows; refresh the changes and expand it from its row",
        ));
    }
    // The unstaged side lists the working tree, so the folder must be a real
    // directory there; the staged side lists the index, where a deleted folder may still be staged.
    let listable = match side {
        ChangesSide::Unstaged => is_dir,
        ChangesSide::Staged => !is_symlink,
    };
    if !listable {
        return Err(refused("is not a folder in the worktree"));
    }
    changed_dir_children(worktree, dir, side).map_err(|e| ChildrenError::Git(format!("{e:#}")))
}

/// `GET /api/v1/sessions/:id/changes/children`: one level of a folded folder. The
/// read is a blocking git call with no server deadline; the browser gives up on it.
async fn get_children(
    State(state): State<AppState>,
    Path(id): Path<String>,
    DuxQuery(query): DuxQuery<ChildrenQuery>,
) -> Response {
    if !id_within_bound(&id) {
        return unknown_session();
    }
    let side = match query.side.as_str() {
        "staged" => dux_core::git::ChangesSide::Staged,
        "unstaged" => dux_core::git::ChangesSide::Unstaged,
        _ => {
            return Answer::prose(
                Reason::Invalid,
                Prose::new()
                    .text("The side must be ")
                    .name("staged")
                    .text(" or ")
                    .name("unstaged")
                    .text("."),
            )
            .field("side")
            .into_response();
        }
    };
    // Resolved from the agent's folder: git repos read through git, dux-created
    // non-repo folders read one level lazily from disk, and other non-repos get
    // the folder's own quiet sentence.
    let worktree = match crate::git_routes::resolve_changes_directory(&state, id.clone()).await {
        Ok(crate::git_routes::ChangesDirectory::Git(worktree)) => worktree,
        Ok(crate::git_routes::ChangesDirectory::PlainFolder(folder)) => {
            return list_plain_folder_children(&state, folder, query.dir, side).await;
        }
        Err(resp) => return resp.into_response(),
    };
    let dir = query.dir.clone();
    let wt = worktree.clone();
    let listing = state.changes.cached_listing(&id);
    if listing.is_none() {
        state.changes.note_fresh_validation_read();
    }
    // A folder expansion: a git child stopped at its deadline says only that,
    // since nothing refetches the folder by itself; a failure's text has the worktree path stripped.
    let answer = tokio::task::spawn_blocking(move || {
        dux_core::git::as_folder_read(|| list_children(&wt, &dir, side, listing))
            .map_err(|e| (e, std::fs::canonicalize(&wt).ok()))
    })
    .await;
    match answer {
        Ok(Ok(children)) => Json(ChildrenResponseBody {
            dir: query.dir,
            side: match side {
                dux_core::git::ChangesSide::Staged => "staged",
                dux_core::git::ChangesSide::Unstaged => "unstaged",
            },
            children: crate::changes::sorted_views(&children),
        })
        .into_response(),
        Ok(Err((ChildrenError::Refused(why), canonical))) => (
            StatusCode::BAD_REQUEST,
            dux_core::git::redact_resolved_worktree_path(&why, &worktree, canonical.as_deref()),
        )
            .into_response(),
        Ok(Err((ChildrenError::Git(detail), canonical))) => {
            dux_core::logger::warn(&format!("[web] could not list a folder: {detail}"));
            (
                StatusCode::CONFLICT,
                [(header::RETRY_AFTER, RETRY_AFTER_SECS.to_string())],
                format!(
                    "Could not list the folder. {}",
                    dux_core::git::redact_resolved_worktree_path(
                        &detail,
                        &worktree,
                        canonical.as_deref(),
                    )
                ),
            )
                .into_response()
        }
        Err(e) => blocking_failed("git", &e),
    }
}

async fn claim_plain_folder_delete(
    state: &AppState,
    folder: std::path::PathBuf,
    target: std::path::PathBuf,
) -> Result<
    (
        dux_core::worktree_ops::WorktreeOpGuard,
        dux_core::worktree_ops::DestructiveClaim,
    ),
    Box<Response>,
> {
    let ops = state.engine.worktree_ops().clone();
    let claimed = tokio::task::spawn_blocking(move || {
        let root_hold = ops
            .hold(&folder, dux_core::worktree_ops::WorktreeOpKind::EditorWrite)
            .map_err(|refused| {
                let (message, segments) = refused.sentence("delete the entry").into_parts();
                match segments {
                    Some(segments) => Prose::from_segments(segments),
                    None => Prose::new().text(message),
                }
            })?;
        let claim = ops
            .claim_for_destructive_as(
                &target,
                dux_core::worktree_ops::DESTRUCTIVE_CLAIM_WAIT,
                "a changes-pane delete",
            )
            .map_err(|reason| {
                Prose::new()
                    .text("dux did not delete ")
                    .name(dux_core::home_path::shorten_home(&target))
                    .text(format!(": {reason}."))
            })?;
        Ok::<_, Prose>((root_hold, claim))
    })
    .await;
    match claimed {
        Ok(Ok(guards)) => Ok(guards),
        Ok(Err(prose)) => Err(Box::new(
            Answer::prose(Reason::InTheWay, prose).into_response(),
        )),
        Err(e) => Err(Box::new(
            crate::answer::task_failed("delete the file", &e).into_response(),
        )),
    }
}

/// `POST /api/v1/sessions/:id/changes/discard`: permanently delete a file or
/// folder inside a dux-created standalone folder that has no git repository.
async fn discard_plain_folder_entry(
    State(state): State<AppState>,
    Path(id): Path<String>,
    DuxJson(op): DuxJson<PlainDiscardOp>,
) -> Response {
    if !id_within_bound(&id) {
        return crate::answer::unknown(Subject::Session).into_response();
    }
    let access = match state.engine.session_git_access(id.clone()).await {
        Ok(Some(access)) => access,
        Ok(None) => return crate::answer::unknown(Subject::Session).into_response(),
        Err(unanswered) => return unanswered.into_response(),
    };
    let folder = access.directory().to_path_buf();
    let path = op.path;
    if !dux_core::model::is_lexically_normal_path(&path) {
        return invalid_plain_path(&path).into_response();
    }
    if path == dux_core::agent_folders::MARKER_FILE_NAME {
        return protected_marker_answer().into_response();
    }
    let folders = match state.engine.admit_write(RowChange::Agent(id.clone())).await {
        Ok(folders) => folders,
        Err(refusal) => return refusal.into_response(),
    };
    if !access.lists_plain_folder() {
        return Answer::new(
            Reason::Refused,
            "dux only discards files from this pane in a standalone folder it created that has no \
             git repository.",
        )
        .into_response();
    }
    let folder_for_check = folder.clone();
    let path_for_check = path.clone();
    match tokio::task::spawn_blocking(move || {
        dux_core::plain_folder::validate_delete_target(&folder_for_check, &path_for_check)
    })
    .await
    {
        Ok(Ok(())) => {}
        Ok(Err(err)) => return plain_discard_error_response(&path, err),
        Err(e) => return crate::answer::task_failed("delete the file", &e).into_response(),
    }
    let target = folder.join(&path);
    // Removing a link touches only the link, so a link is judged by where it sits,
    // never by where it points.
    let is_link =
        std::fs::symlink_metadata(&target).is_ok_and(|meta| meta.file_type().is_symlink());
    let (landing, landing_paths) = if is_link {
        (
            Landing::At,
            vec![target.parent().unwrap_or(&folder).to_path_buf()],
        )
    } else {
        (Landing::Taking, vec![target.clone()])
    };
    if let Err(refusal) = refuse_landing(folders, landing_paths, landing).await {
        return refusal.into_response();
    }

    // Hold the folder root and claim the target path before checking occupancy and deleting.
    let (root_hold, claim) =
        match claim_plain_folder_delete(&state, folder.clone(), target.clone()).await {
            Ok(guards) => guards,
            Err(resp) => return *resp,
        };

    let check = match state.engine.destructive_check(target).await {
        Ok(check) => check,
        Err(unanswered) => return unanswered.into_response(),
    };
    let folder_for_delete = folder.clone();
    let path_for_delete = path.clone();
    let outcome = tokio::task::spawn_blocking(move || {
        let _root_hold = root_hold;
        let claims = [&claim];
        dux_core::plain_folder::delete_entry(&folder_for_delete, &path_for_delete, || {
            check.clear_prose(&claims, "delete")
        })
    })
    .await;

    match outcome {
        Ok(Ok(())) => {
            refresh_changed_files_now(&state, id, &folder);
            StatusCode::OK.into_response()
        }
        Ok(Err(err)) => plain_discard_error_response(&path, err),
        Err(e) => crate::answer::task_failed("delete the file", &e).into_response(),
    }
}

async fn list_plain_folder_children(
    state: &AppState,
    folder: std::path::PathBuf,
    dir: String,
    side: dux_core::git::ChangesSide,
) -> Response {
    if side == dux_core::git::ChangesSide::Staged {
        return Answer::new(
            Reason::Invalid,
            "This folder has no git repository, so it has no staged files.",
        )
        .field("side")
        .into_response();
    }
    if dir.is_empty() {
        return Answer::new(Reason::Invalid, "Name a subfolder to list its contents.")
            .field("dir")
            .into_response();
    }
    let dir_for_list = dir.clone();
    let max_bytes = state.live_limits.plain_folder_line_count_max_bytes();
    let cache = state.changes.plain_folder_cache();
    let answer = tokio::task::spawn_blocking(move || {
        dux_core::plain_folder::list_level_cached(&folder, &dir_for_list, max_bytes, Some(&cache))
    })
    .await;
    match answer {
        Ok(Ok(children)) => Json(ChildrenResponseBody {
            dir,
            side: "unstaged",
            children: crate::changes::sorted_views(&children),
        })
        .into_response(),
        Ok(Err(err)) => plain_list_error_response(&dir, err),
        Err(e) => crate::answer::task_failed("list the folder", &e).into_response(),
    }
}

fn plain_list_error_response(dir: &str, err: PlainFolderListError) -> Response {
    match err {
        PlainFolderListError::InvalidPath => Answer::prose(
            Reason::Invalid,
            Prose::new()
                .name(dir)
                .text(" is not a valid folder path inside this agent's folder."),
        )
        .field("dir")
        .into_response(),
        PlainFolderListError::ProtectedMarker | PlainFolderListError::NotADirectory => {
            Answer::prose(
                Reason::Invalid,
                Prose::new().name(dir).text(" is not a folder."),
            )
            .field("dir")
            .into_response()
        }
        PlainFolderListError::Symlink => Answer::prose(
            Reason::Refused,
            Prose::new()
                .name(dir)
                .text(" is a symbolic link; dux does not follow links in this list."),
        )
        .field("dir")
        .into_response(),
        PlainFolderListError::SymlinkTraversal => Answer::prose(
            Reason::Refused,
            Prose::new()
                .name(dir)
                .text(" goes through a symbolic link; dux does not follow links in this list."),
        )
        .field("dir")
        .into_response(),
        PlainFolderListError::EscapesFolder => Answer::prose(
            Reason::Invalid,
            Prose::new()
                .name(dir)
                .text(" leaves this agent's folder, so dux did not list it."),
        )
        .field("dir")
        .into_response(),
        PlainFolderListError::NotFound => Answer::prose(
            Reason::Unknown,
            Prose::new()
                .name(format!("{dir}/"))
                .text(" is not in this folder anymore; it may have been removed."),
        )
        .subject(Subject::Folder)
        .into_response(),
        PlainFolderListError::NonUtf8Name => Answer::prose(
            Reason::Refused,
            Prose::new()
                .name(dir)
                .text(" cannot be opened because its name is not valid UTF-8."),
        )
        .field("dir")
        .into_response(),
        PlainFolderListError::Io(err) => {
            crate::answer::from_io(&err, Subject::Folder, "list the folder").into_response()
        }
    }
}

fn plain_discard_error_response(path: &str, err: PlainFolderDeleteError) -> Response {
    match err {
        PlainFolderDeleteError::InvalidPath => invalid_plain_path(path).into_response(),
        PlainFolderDeleteError::ProtectedMarker => protected_marker_answer().into_response(),
        PlainFolderDeleteError::SymlinkTraversal => Answer::prose(
            Reason::Invalid,
            Prose::new()
                .name(path)
                .text(" goes through a symbolic link, so dux did not delete it."),
        )
        .field("path")
        .into_response(),
        PlainFolderDeleteError::EscapesFolder => Answer::prose(
            Reason::Invalid,
            Prose::new()
                .name(path)
                .text(" leaves this agent's folder, so dux did not delete it."),
        )
        .field("path")
        .into_response(),
        PlainFolderDeleteError::NotFound => Answer::prose(
            Reason::Unknown,
            Prose::new()
                .name(path)
                .text(" is not in this folder anymore; it may already have been deleted."),
        )
        .subject(Subject::File)
        .into_response(),
        PlainFolderDeleteError::NonUtf8Name => Answer::prose(
            Reason::Refused,
            Prose::new()
                .name(path)
                .text(" cannot be deleted from this pane because its name is not valid UTF-8."),
        )
        .field("path")
        .into_response(),
        PlainFolderDeleteError::Occupied(prose) => {
            Answer::prose(Reason::Refused, prose).into_response()
        }
        PlainFolderDeleteError::Io(err) => {
            crate::answer::from_io(&err, Subject::File, "delete the file").into_response()
        }
    }
}

fn protected_marker_answer() -> Answer {
    Answer::prose(
        Reason::Refused,
        Prose::new()
            .name(dux_core::agent_folders::MARKER_FILE_NAME)
            .text(
                " marks this folder as one dux created, so dux will not delete it from the \
                 Changes pane.",
            ),
    )
    .field("path")
}

fn invalid_plain_path(path: &str) -> Answer {
    Answer::prose(
        Reason::Invalid,
        Prose::new()
            .name(path)
            .text(" is not a valid path inside this agent's folder, so dux did not delete it."),
    )
    .field("path")
}

async fn get_changes(State(state): State<AppState>, Path(id): Path<String>) -> Response {
    // Length-bound the id before any lookup. Count characters, not bytes, so a
    // multi-byte id is not rejected early by its UTF-8 length.
    if !id_within_bound(&id) {
        return unknown_session();
    }
    // 404 if the session is unknown (reuse the shared worktree resolver).
    if let Err(resp) = resolve_worktree(&state, id.clone()).await {
        return resp.into_response();
    }
    match state.changes.get(&id).await {
        Ok(c) => Json(ChangesResponseBody {
            rev: c.rev,
            staged: c.staged,
            unstaged: c.unstaged,
        })
        .into_response(),
        // The session vanished between the resolve and the read.
        Err(GitError::SessionNotFound) => crate::rest_common::unknown_session(),
        Err(GitError::Unanswered(unanswered)) => unanswered.into_response(),
        // A git lock/rebase (or other git failure): the service already logged it.
        Err(GitError::Git) => (
            StatusCode::CONFLICT,
            [(header::RETRY_AFTER, RETRY_AFTER_SECS.to_string())],
            CHANGES_UNREADABLE,
        )
            .into_response(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use dux_core::git::ChangesSide;

    /// How long one folder-children request takes and how many git processes
    /// one refresh tick of three expanded folders runs, validated against a
    /// fresh listing (a cold cache) and against the cached one. Ignored: it
    /// needs a prepared repository and prints numbers rather than asserting.
    ///
    /// `DUX_FOLD_BENCH_REPO`=<repo with a 30,000-file `node_modules`> \
    ///   cargo test --release -p dux-web --lib `measure_folder_children` -- --ignored --nocapture
    #[test]
    #[ignore = "needs a prepared repository and prints numbers rather than asserting"]
    fn measure_folder_children_against_a_prepared_repository() {
        let Ok(repo) = std::env::var("DUX_FOLD_BENCH_REPO") else {
            eprintln!("DUX_FOLD_BENCH_REPO is not set; nothing measured");
            return;
        };
        let worktree = std::path::PathBuf::from(repo);
        let cached = dux_core::git::changed_files_for_display(&worktree).expect("listing");
        let dirs = ["node_modules", "node_modules/pkg0", "node_modules/pkg1"];

        for (label, use_cache) in [("fresh listing", false), ("cached listing", true)] {
            let mut times = Vec::new();
            for _ in 0..5 {
                let began = std::time::Instant::now();
                let listing = use_cache.then(|| cached.clone());
                let rows = list_children(&worktree, "node_modules", ChangesSide::Unstaged, listing)
                    .unwrap_or_else(|_| panic!("listable"));
                times.push(began.elapsed().as_secs_f64() * 1000.0);
                assert_eq!(rows.len(), 600);
            }
            times.sort_by(|a, b| a.partial_cmp(b).unwrap());
            eprintln!(
                "{label}: node_modules children median {:.1} ms, worst {:.1} ms (n=5)",
                times[2], times[4]
            );

            // One refresh tick: every expanded folder asked again.
            let trace = std::env::temp_dir().join(format!(
                "dux-fold-trace-{}-{use_cache}.jsonl",
                std::process::id()
            ));
            let _ = std::fs::remove_file(&trace);
            // SAFETY: this line is reached only with DUX_FOLD_BENCH_REPO set (the test
            // returns at its start otherwise), which only the benchmark command above
            // does, running this test alone; an `--ignored` run of the suite without it
            // returns before touching the environment.
            unsafe { std::env::set_var("GIT_TRACE2_EVENT", &trace) };
            for dir in dirs {
                let listing = use_cache.then(|| cached.clone());
                list_children(&worktree, dir, ChangesSide::Unstaged, listing)
                    .unwrap_or_else(|_| panic!("{dir} listable"));
            }
            // SAFETY: as for the set above.
            unsafe { std::env::remove_var("GIT_TRACE2_EVENT") };
            let events = std::fs::read_to_string(&trace).unwrap_or_default();
            let processes = events
                .lines()
                .filter(|line| line.contains("\"event\":\"start\""))
                .count();
            eprintln!("{label}: one tick of 3 expanded folders runs {processes} git processes");
        }
    }
}
