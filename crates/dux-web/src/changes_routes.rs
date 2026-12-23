//! `GET /api/v1/sessions/:id/changes`: a session's changed files, backed by
//! [`crate::changes::ChangesService`]; and
//! `GET /api/v1/sessions/:id/changes/children`: one level of a folded folder.
//!
//! The 200 body is not `dux_core::viewmodel::ChangedFilesView`, which carries a
//! global watched session id and has no `rev`.

use axum::{
    Json, Router,
    extract::State,
    http::StatusCode,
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
use crate::git_routes::{refresh_changed_files_now, resolve_worktree, session_missing_or_deleting};
use crate::rest_common::{
    DuxJson, DuxPath as Path, DuxQuery, Landing, guard_destructive_targets_answered,
    id_within_bound, refuse_landing_answered, unknown_session,
};
use crate::server::AppState;

/// `Retry-After` seconds returned with a 503 so a client backs off before
/// refetching during a transient git lock or rebase.
const RETRY_AFTER_SECS: u64 = 2;

/// The 503 prose when the changed files cannot be read: it names what dux cannot
/// do and leaves git's text to `dux.log`, where every failed read is written.
fn changes_unreadable_prose() -> Prose {
    Prose::new()
        .text(
            "Cannot list the changed files for this agent right now. Try again in a moment; the \
             details are in ",
        )
        .name("dux.log")
        .text(".")
}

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
    InvalidDir(Prose),
    Git(String),
    /// git found the agent's folder is not what dux believes, and ran nothing.
    Refused(Prose),
}

/// What a failed folder listing tells the browser, with `worktree`'s path out of
/// the whole words before they are cut.
fn children_unavailable_message(
    detail: &str,
    worktree: &std::path::Path,
    canonical: Option<&std::path::Path>,
) -> String {
    let redacted = dux_core::git::redacted_status_words(detail, worktree, canonical);
    let redacted = redacted.trim();
    if redacted.ends_with(['.', '!', '?']) {
        format!("Could not list the folder right now. {redacted} Try again in a moment.")
    } else {
        format!("Could not list the folder right now. {redacted}. Try again in a moment.")
    }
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
    if dir.is_empty() {
        return Err(ChildrenError::InvalidDir(Prose::new().text(
            "Choose a folder inside this working copy to list its changes.",
        )));
    }
    if !dux_core::model::is_lexically_normal_path(dir) {
        return Err(ChildrenError::InvalidDir(
            Prose::new().text("Cannot list ").name(dir).text(
                " because it is not a plain path inside this working copy. Choose a folder \
                     from the changes list and try again.",
            ),
        ));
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
    // The listing the pane shows (the service's cache), or a fresh read in the
    // worktree's lane when nothing is cached; a folder inside a folded one is asked of git.
    let (staged, unstaged) = match listing {
        Some(listing) => listing,
        None => dux_core::changes_lane::request_changed_files(worktree)
            .map_err(|e| ChildrenError::Git(dux_core::format_whole!("{e:#}")))?,
    };
    let files = match side {
        ChangesSide::Staged => &staged,
        ChangesSide::Unstaged => &unstaged,
    };
    let listed = match dux_core::model::listing_row_for(files, dir) {
        Some(row) if row.path == dir => row.is_expandable(),
        Some(_) => rows_answering(worktree, files, side, &[dir.to_string()])
            .map_err(|e| ChildrenError::Git(dux_core::format_whole!("{e:#}")))?
            .contains(dir),
        None => false,
    };
    if !listed {
        return Err(ChildrenError::InvalidDir(
            Prose::new().text("Cannot expand ").name(&shown).text(
                " because it is not a folder the changes list shows. Refresh the changes and \
                     expand a folder from its row.",
            ),
        ));
    }
    // The unstaged side lists the working tree, so the folder must be a real
    // directory there; the staged side lists the index, where a deleted folder may still be staged.
    let listable = match side {
        ChangesSide::Unstaged => is_dir,
        ChangesSide::Staged => !is_symlink,
    };
    if !listable {
        return Err(ChildrenError::InvalidDir(
            Prose::new().text("Cannot expand ").name(&shown).text(
                " because it is not a folder in this working copy. Refresh the changes and \
                     expand a folder from its row.",
            ),
        ));
    }
    changed_dir_children(worktree, dir, side)
        .map_err(|e| ChildrenError::Git(dux_core::format_whole!("{e:#}")))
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
    let (worktree, check) =
        match crate::git_routes::resolve_changes_directory(&state, id.clone()).await {
            Ok(crate::git_routes::ChangesDirectory::Git(worktree, check)) => (worktree, check),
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
        check
            .confirm("list the folder")
            .map_err(|refused| (ChildrenError::Refused(refused.into_prose()), None))?;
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
        Ok(Err((ChildrenError::InvalidDir(prose), _))) => Answer::prose(Reason::Invalid, prose)
            .field("dir")
            .into_response(),
        Ok(Err((ChildrenError::Refused(prose), _))) => {
            Answer::prose(Reason::Refused, prose).into_response()
        }
        Ok(Err((ChildrenError::Git(detail), canonical))) => {
            dux_core::logger::warn(&format!("[web] could not list a folder: {detail}"));
            let message = children_unavailable_message(&detail, &worktree, canonical.as_deref());
            Answer::new(Reason::Unavailable, message)
                .retry_after(RETRY_AFTER_SECS)
                .into_response()
        }
        Err(e) => crate::answer::task_failed("list the folder", &e).into_response(),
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
        return Answer::prose(
            Reason::Refused,
            dux_core::plain_folder::discard_refusal_prose(),
        )
        .into_response();
    }
    let folder_for_check = folder.clone();
    let path_for_check = path.clone();
    let prepared = match tokio::task::spawn_blocking(move || {
        dux_core::plain_folder::prepare_delete(&folder_for_check, &path_for_check)
    })
    .await
    {
        Ok(Ok(prepared)) => prepared,
        Ok(Err(err)) => return plain_discard_error_response(&path, err),
        Err(e) => return crate::answer::task_failed("delete the file", &e).into_response(),
    };
    let target = prepared.target().to_path_buf();
    #[cfg(test)]
    tests::run_after_check_hook(&target);
    // Removing a link touches only the link at its own path, never its target.
    let landing = if prepared.is_symlink() {
        Landing::UnlinkingLink
    } else {
        Landing::Taking
    };
    if let Err(refusal) = refuse_landing_answered(folders, vec![target.clone()], landing).await {
        return refusal.into_response();
    }

    // Hold the folder root and claim the target path before checking occupancy and deleting.
    let guard = match guard_destructive_targets_answered(
        &state,
        folder.clone(),
        vec![target.clone()],
        dux_core::worktree_ops::WorktreeOpKind::EditorWrite,
        "a changes-pane delete",
        "delete the entry",
    )
    .await
    {
        Ok(guard) => guard,
        Err(resp) => return resp.into_response(),
    };

    let check = match state.engine.destructive_check(target).await {
        Ok(check) => check,
        Err(unanswered) => return unanswered.into_response(),
    };
    let outcome = tokio::task::spawn_blocking(move || {
        let guarded = check.clone();
        guarded.unless_silent(dux_core::folder_wait::Doing::Deleting, None, move || {
            let claims: Vec<&dux_core::worktree_ops::DestructiveClaim> =
                guard.claims.iter().collect();
            prepared.delete(|| check.clear_prose(&claims, "delete"))
        })
    })
    .await;

    match outcome {
        Ok(Ok(Ok(()))) => {
            refresh_changed_files_now(&state, id, &folder);
            StatusCode::OK.into_response()
        }
        Ok(Ok(Err(err))) => plain_discard_error_response(&path, err),
        Ok(Err(silent)) => Answer::prose(Reason::NoAnswer, silent).into_response(),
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
        PlainFolderDeleteError::InvalidPath => Answer::prose(Reason::Invalid, err.into_prose(path))
            .field("path")
            .into_response(),
        PlainFolderDeleteError::ProtectedMarker | PlainFolderDeleteError::SameFileAsMarker => {
            Answer::prose(Reason::Refused, err.into_prose(path))
                .field("path")
                .into_response()
        }
        PlainFolderDeleteError::SymlinkTraversal | PlainFolderDeleteError::EscapesFolder => {
            Answer::prose(Reason::Invalid, err.into_prose(path))
                .field("path")
                .into_response()
        }
        PlainFolderDeleteError::NotFound => Answer::prose(Reason::Unknown, err.into_prose(path))
            .subject(Subject::File)
            .into_response(),
        PlainFolderDeleteError::NonUtf8Name => Answer::prose(Reason::Refused, err.into_prose(path))
            .field("path")
            .into_response(),
        PlainFolderDeleteError::Occupied(prose) => {
            Answer::prose(Reason::Refused, prose).into_response()
        }
        PlainFolderDeleteError::Changed => Answer::prose(Reason::Changed, err.into_prose(path))
            .subject(Subject::File)
            .into_response(),
        PlainFolderDeleteError::Io(err) => {
            crate::answer::from_io(&err, Subject::File, "delete the file").into_response()
        }
    }
}

fn protected_marker_answer() -> Answer {
    Answer::prose(
        Reason::Refused,
        PlainFolderDeleteError::ProtectedMarker
            .into_prose(dux_core::agent_folders::MARKER_FILE_NAME),
    )
    .field("path")
}

fn invalid_plain_path(path: &str) -> Answer {
    Answer::prose(
        Reason::Invalid,
        PlainFolderDeleteError::InvalidPath.into_prose(path),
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
        Err(GitError::SessionNotFound) => session_missing_or_deleting(&state, id).into_response(),
        Err(GitError::Unanswered(unanswered)) => unanswered.into_response(),
        Err(GitError::Refused(refused)) => Answer::prose(Reason::Refused, refused).into_response(),
        // A git lock/rebase (or other git failure): the service already logged it.
        Err(GitError::Git) => Answer::prose(Reason::Unavailable, changes_unreadable_prose())
            .retry_after(RETRY_AFTER_SECS)
            .into_response(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use dux_core::git::ChangesSide;
    use std::sync::{Mutex, OnceLock};

    type AfterCheckHook = Box<dyn FnOnce(&std::path::Path) + Send>;

    fn after_check_hook() -> &'static Mutex<Option<AfterCheckHook>> {
        static HOOK: OnceLock<Mutex<Option<AfterCheckHook>>> = OnceLock::new();
        HOOK.get_or_init(|| Mutex::new(None))
    }

    pub(super) fn run_after_check_hook(target: &std::path::Path) {
        if let Some(hook) = after_check_hook()
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .take()
        {
            hook(target);
        }
    }

    fn set_after_check_hook(hook: impl FnOnce(&std::path::Path) + Send + 'static) {
        *after_check_hook()
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner) = Some(Box::new(hook));
    }

    async fn boot_plain_folder_router(
        tmp: &dux_core::test_scratch::ScratchDir,
    ) -> (Router, std::path::PathBuf) {
        use axum::body::Body;
        use axum::http::Request;
        use tower::ServiceExt as _;

        let root = tmp.path();
        let config_dir = root.join("config");
        let paths = dux_core::config::DuxPaths {
            root: config_dir.clone(),
            config_path: config_dir.join("config.toml"),
            sessions_db_path: config_dir.join("sessions.sqlite3"),
            worktrees_root: root.join("worktrees"),
            lock_path: config_dir.join("dux.lock"),
            socket_path: config_dir.join("dux.sock"),
        };
        std::fs::create_dir_all(&config_dir).unwrap();
        let made = dux_core::agent_folders::create_agent_folder(&root.join("agents"), "made")
            .expect("create made");

        let now = chrono::Utc::now();
        let session = dux_core::model::AgentSession {
            id: "made".to_string(),
            slot_tab_id: "made-slot".to_string(),
            provider: dux_core::model::ProviderKind::new("claude"),
            title: Some("made".to_string()),
            started_providers: Vec::new(),
            desired_running: false,
            auto_reopen_enabled: false,
            status: dux_core::model::SessionStatus::Detached,
            created_at: now,
            updated_at: now,
            last_focused_tab: None,
            workspace: dux_core::model::AgentWorkspace::Folder(dux_core::model::FolderWorkspace {
                folder_path: made.path.to_string_lossy().into_owned(),
                origin: dux_core::model::FolderOrigin::CreatedByDux(made.identity),
            }),
        };
        let store = dux_core::storage::SessionStore::open(&paths.sessions_db_path).unwrap();
        store.create_session(&session).unwrap();
        drop(store);

        let mut engine = crate::bootstrap::bootstrap_engine(&paths).expect("bootstrap");
        dux_core::test_provider::defuse_config(&mut engine.config);
        let handle = crate::test_support::spawn_test_engine(engine, tmp);
        let app = crate::server::build_app(
            handle,
            Router::<AppState>::new(),
            crate::server::RouterParams::plain_http(),
        );

        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
        loop {
            let resp = app
                .clone()
                .oneshot(
                    Request::builder()
                        .method("GET")
                        .uri("/api/v1/sessions/made")
                        .body(Body::empty())
                        .unwrap(),
                )
                .await
                .unwrap();
            let bytes = axum::body::to_bytes(resp.into_body(), usize::MAX)
                .await
                .unwrap();
            let view: serde_json::Value = serde_json::from_slice(&bytes).unwrap();
            if view["workspace"]["repo_status"] == "no_repo" {
                break;
            }
            assert!(std::time::Instant::now() < deadline, "probe never settled");
            tokio::time::sleep(std::time::Duration::from_millis(20)).await;
        }
        (app, made.path)
    }

    #[tokio::test]
    async fn discard_refuses_with_changed_and_keeps_disk_when_entry_is_swapped_after_check() {
        use axum::body::Body;
        use axum::http::Request;
        use tower::ServiceExt as _;

        let tmp = dux_core::test_scratch::ScratchDir::new();
        let (app, made_path) = boot_plain_folder_router(&tmp).await;
        let outside = tmp.path().join("outside");
        std::fs::create_dir(&outside).unwrap();
        let entry = made_path.join("entry");
        std::os::unix::fs::symlink(&outside, &entry).unwrap();

        // Between the initial check (seeing a symlink) and removal, replace `entry` with a real
        // directory containing a user file: nothing may be removed and the answer must say it changed.
        set_after_check_hook(|target| {
            std::fs::remove_file(target).unwrap();
            std::fs::create_dir(target).unwrap();
            std::fs::write(target.join("keep.txt"), "important\n").unwrap();
        });

        let resp = app
            .oneshot(
                Request::builder()
                    .method("POST")
                    .uri("/api/v1/sessions/made/changes/discard")
                    .header("content-type", "application/json")
                    .body(Body::from(r#"{"path":"entry"}"#))
                    .unwrap(),
            )
            .await
            .unwrap();
        let status = resp.status();
        let reason = resp
            .headers()
            .get("x-dux-reason")
            .and_then(|v| v.to_str().ok())
            .map(str::to_string);
        let subject = resp
            .headers()
            .get("x-dux-subject")
            .and_then(|v| v.to_str().ok())
            .map(str::to_string);
        let body_bytes = axum::body::to_bytes(resp.into_body(), usize::MAX)
            .await
            .unwrap();
        let body: serde_json::Value =
            serde_json::from_slice(&body_bytes).unwrap_or(serde_json::Value::Null);

        assert_eq!(status, StatusCode::CONFLICT, "body={body}");
        assert_eq!(reason.as_deref(), Some("changed"), "body={body}");
        assert_eq!(subject.as_deref(), Some("file"), "body={body}");
        assert_eq!(body["error"], "changed", "body={body}");
        assert!(
            body["message"]
                .as_str()
                .is_some_and(|m| m.contains("changed") && m.ends_with('.')),
            "body={body}"
        );
        assert!(
            body["segments"]
                .as_array()
                .is_some_and(|segs| segs.iter().any(|s| s["name"] == "entry")),
            "expected entry name chip in {body}"
        );
        assert!(
            entry.join("keep.txt").exists(),
            "swapped directory and its file must not be removed"
        );
    }

    #[tokio::test]
    async fn same_file_as_marker_response_names_entry_and_marker_as_chips() {
        let resp = plain_discard_error_response(
            ".DUX-AGENT-FOLDER",
            PlainFolderDeleteError::SameFileAsMarker,
        );
        assert_eq!(resp.status(), StatusCode::UNPROCESSABLE_ENTITY);
        assert_eq!(
            resp.headers()
                .get("x-dux-reason")
                .and_then(|v| v.to_str().ok()),
            Some("refused")
        );
        assert_eq!(
            resp.headers()
                .get("x-dux-field")
                .and_then(|v| v.to_str().ok()),
            Some("path")
        );
        let bytes = axum::body::to_bytes(resp.into_body(), usize::MAX)
            .await
            .unwrap();
        let body: serde_json::Value = serde_json::from_slice(&bytes).unwrap();
        assert_eq!(body["error"], "refused");
        let message = body["message"].as_str().unwrap();
        assert!(
            message.contains("is the same file as") && message.ends_with('.'),
            "{body}"
        );
        let segs = body["segments"].as_array().unwrap();
        assert!(
            segs.iter().any(|s| s["name"] == ".DUX-AGENT-FOLDER"),
            "{body}"
        );
        assert!(
            segs.iter()
                .any(|s| s["name"] == dux_core::agent_folders::MARKER_FILE_NAME),
            "{body}"
        );
    }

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

    /// What a failed listing tells the browser has the worktree's path out of it
    /// before it is cut, so no piece of the path shows.
    #[test]
    fn a_listing_failure_s_path_is_redacted_before_it_is_cut() {
        let worktree = std::path::PathBuf::from(format!("/somewhere/{}", "p".repeat(80)));
        let said = format!(
            "{} {}/f.txt is wrong {}",
            "w".repeat(dux_core::command_output::STATUS_OUTPUT_CHARS - 20),
            worktree.display(),
            "t".repeat(dux_core::command_output::STATUS_OUTPUT_CHARS)
        );

        let message = children_unavailable_message(&said, &worktree, None);

        assert!(!message.contains("/somewhere"), "{message}");
        assert!(
            message.contains("the full output is in dux.log"),
            "{message}"
        );
    }

    /// The failure the route words is git's whole text, so the path is redacted
    /// from all of it rather than from a text already cut.
    #[test]
    fn a_folder_git_cannot_list_fails_with_git_s_whole_words() {
        let words = "y".repeat(dux_core::command_output::STATUS_OUTPUT_CHARS * 2);
        let repo = tempfile::tempdir().unwrap();
        for args in [
            vec!["init", "-q", "-b", "main"],
            vec!["config", "core.repositoryformatversion", "1"],
        ] {
            let ok = dux_core::test_git::fixture_git()
                .args(&args)
                .current_dir(repo.path())
                .status()
                .unwrap()
                .success();
            assert!(ok, "git {args:?}");
        }
        let ok = dux_core::test_git::fixture_git()
            .args(["config", &format!("extensions.{words}"), "true"])
            .current_dir(repo.path())
            .status()
            .unwrap()
            .success();
        assert!(ok);

        let Err(ChildrenError::Git(detail)) =
            list_children(repo.path(), "src", ChangesSide::Unstaged, None)
        else {
            panic!("git cannot read the repository");
        };

        assert!(detail.contains(&words), "{detail}");
        assert!(!detail.contains("dux.log"), "{detail}");
    }
}
