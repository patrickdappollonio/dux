//! The stateless reads the add-project and new-agent dialogs need:
//!
//! - `GET /api/v1/browse?path=` lists a directory. An absent or empty `path`
//!   resolves `defaults.start_directory` from the live engine config. The reply
//!   echoes the resolved path.
//! - `GET /api/v1/agent-name` generates a two-word pet name for the new-agent
//!   dialog's randomized-name preview.
//! - `GET /api/v1/standalone-agent/project-shortcuts` lists the projects the
//!   New standalone agent picker offers as folder shortcuts, ready to render:
//!   the rows, which are greyed out and why, and the caption are all built by
//!   `dux_core::standalone_shortcuts`, the same rows the terminal UI draws.
//!
//! Filesystem reads run off the async reactor, through `spawn_blocking`.
//!
//! Browse has no root restriction or sandbox: any client that can reach the server
//! can list any directory the server process can read, which is the single-tenant
//! trust model; the only boundary is who can reach the listening address.

use axum::{
    Json, Router,
    extract::State,
    response::{IntoResponse, Response},
    routing::{get, post},
};
use dux_core::answer::{Reason, Subject};
use dux_core::prose::Prose;
use serde::{Deserialize, Serialize};

use crate::answer::{Answer, from_io_at, task_failed};
use crate::rest_common::{DuxJson, DuxQuery, refuse_landing_answered};
use crate::server::AppState;

/// Upper bound on the `?path=` query value before any filesystem touch: well above
/// `PATH_MAX`, so it rejects only an abusive string, never a legitimate path.
const MAX_PATH_LEN: usize = 4096;

/// The utility read routes.
pub fn routes() -> Router<AppState> {
    Router::new()
        .route("/api/v1/browse", get(browse))
        .route("/api/v1/browse/mkdir", post(mkdir))
        .route("/api/v1/agent-name", get(agent_name))
        .route(
            "/api/v1/standalone-agent/project-shortcuts",
            get(standalone_project_shortcuts),
        )
}

#[derive(Deserialize)]
struct BrowseQuery {
    #[serde(default)]
    path: Option<String>,
}

/// A single directory entry in the project picker, mirroring the frontend's
/// `DirEntryView` (`browseApi.ts` / `types.ts`).
#[derive(Serialize)]
struct DirEntryView {
    path: String,
    label: String,
    is_git_repo: bool,
    is_parent: bool,
}

/// The browse reply: the resolved directory plus its child entries.
#[derive(Serialize)]
struct BrowseReply {
    path: String,
    entries: Vec<DirEntryView>,
}

#[cfg(test)]
tokio::task_local! {
    static ASSERT_OFF_EVENT_LOOP: ();
}

fn resolve_browse_start_dir(raw: String) -> String {
    #[cfg(test)]
    assert!(
        ASSERT_OFF_EVENT_LOOP.try_with(|()| ()).is_err(),
        "resolve_browse_start_dir must run off the async event loop"
    );
    std::path::absolute(&raw)
        .map(|abs| dux_core::project_browser::canonical_or_original(&abs))
        .map(|abs| abs.to_string_lossy().into_owned())
        .unwrap_or(raw)
}

fn browse_path_too_long() -> Response {
    Answer::new(
        Reason::Invalid,
        format!(
            "That path is longer than the {MAX_PATH_LEN} character limit. \
             Choose a shorter path and try again."
        ),
    )
    .field("path")
    .into_response()
}

async fn browse(State(state): State<AppState>, DuxQuery(query): DuxQuery<BrowseQuery>) -> Response {
    // Absent or empty means the configured default, read from the live engine
    // config so a reload is reflected.
    let (raw_dir, resolve_default) = if let Some(p) = query.path.filter(|p| !p.is_empty()) {
        if p.chars().count() > MAX_PATH_LEN {
            return browse_path_too_long();
        }
        (p, false)
    } else {
        match state.engine.browse_start_dir().await {
            Ok(dir) => (dir, true),
            Err(unanswered) => return unanswered.into_response(),
        }
    };

    // Resolving a relative start directory and reading directory entries both
    // touch the filesystem, so both run off the reactor.
    let result = tokio::task::spawn_blocking(move || {
        let dir = if resolve_default {
            resolve_browse_start_dir(raw_dir)
        } else {
            raw_dir
        };
        if dir.chars().count() > MAX_PATH_LEN {
            return Err(());
        }
        let p = std::path::Path::new(&dir);
        let entries = dux_core::project_browser::browser_entries(p)
            .into_iter()
            .map(|e| DirEntryView {
                path: e.path.to_string_lossy().to_string(),
                label: e.label,
                is_git_repo: e.is_git_repo,
                is_parent: e.is_parent,
            })
            .collect::<Vec<_>>();
        Ok((dir, entries))
    })
    .await;

    match result {
        Ok(Ok((path, entries))) => Json(BrowseReply { path, entries }).into_response(),
        Ok(Err(())) => browse_path_too_long(),
        Err(e) => task_failed("list the folder", &e).into_response(),
    }
}

#[derive(Deserialize)]
struct MkdirBody {
    parent: String,
    name: String,
}

/// The mkdir reply: the created directory's full path.
#[derive(Serialize)]
struct MkdirReply {
    path: String,
}

fn validate_mkdir_target(
    parent: &str,
    raw_name: &str,
) -> Result<(String, std::path::PathBuf), Box<Answer>> {
    // The parent is checked as a path string: present, absolute and bounded.
    // Classifying what is there is the inspect endpoint's job, not this route's.
    if parent.is_empty() {
        return Err(Box::new(
            Answer::new(
                Reason::Invalid,
                "A parent folder is required. Choose a folder and try again.",
            )
            .field("parent"),
        ));
    }
    if !std::path::Path::new(parent).is_absolute() {
        // A relative parent would silently resolve against the server cwd.
        return Err(Box::new(
            Answer::new(
                Reason::Invalid,
                "The parent path must be absolute. Choose a folder and try again.",
            )
            .field("parent"),
        ));
    }
    if parent.chars().count() > MAX_PATH_LEN {
        return Err(Box::new(
            Answer::new(
                Reason::Invalid,
                format!(
                    "The parent path is longer than the {MAX_PATH_LEN} character limit. \
                     Choose a shorter path and try again."
                ),
            )
            .field("parent"),
        ));
    }
    let name = raw_name.trim().to_string();
    if name.is_empty() {
        return Err(Box::new(
            Answer::new(
                Reason::Invalid,
                "A folder name is required. Type a name and try again.",
            )
            .field("name"),
        ));
    }
    if name.len() > 255 {
        return Err(Box::new(
            Answer::new(
                Reason::Invalid,
                "That folder name is longer than 255 bytes. Choose a shorter name and try again.",
            )
            .field("name"),
        ));
    }
    if name.contains('/') || name.contains('\0') {
        return Err(Box::new(
            Answer::new(
                Reason::Invalid,
                "A folder name cannot contain path separators or null bytes. \
                 Choose another name and try again.",
            )
            .field("name"),
        ));
    }
    if name == "." || name == ".." {
        return Err(Box::new(
            Answer::prose(
                Reason::Invalid,
                Prose::new().name(&name).text(
                    " is reserved and cannot be used as a folder name. Choose another name and \
                     try again.",
                ),
            )
            .field("name"),
        ));
    }
    if name.starts_with('.') {
        // The picker hides dotfolders, so a dot-named folder would be created
        // invisible and unreachable.
        return Err(Box::new(
            Answer::new(
                Reason::Invalid,
                "Folder names starting with a dot are hidden in the picker. \
                 Choose another name and try again.",
            )
            .field("name"),
        ));
    }
    // The parent and the name each fit; their join still has to. Measured in
    // characters, the unit the parent check above uses.
    let target = std::path::Path::new(parent).join(&name);
    if target.to_string_lossy().chars().count() > MAX_PATH_LEN {
        return Err(Box::new(
            Answer::new(
                Reason::Invalid,
                format!(
                    "The folder's full path is longer than the {MAX_PATH_LEN} character limit. \
                     Choose a shorter name or a shallower parent folder."
                ),
            )
            .field("name"),
        ));
    }
    Ok((name, target))
}

/// `POST /api/v1/browse/mkdir`: create one new directory inside an existing parent. The
/// checks here are shape discipline and non-destructiveness; the GET browses everything.
async fn mkdir(State(state): State<AppState>, DuxJson(body): DuxJson<MkdirBody>) -> Response {
    let parent = body.parent;
    let (name, target) = match validate_mkdir_target(&parent, &body.name) {
        Ok(valid) => valid,
        Err(answer) => return (*answer).into_response(),
    };

    let landing = match state
        .engine
        .admit_write(dux_core::engine::RowChange::NoRow)
        .await
    {
        Ok(folders) => {
            let at = crate::git_routes::Landing::At;
            refuse_landing_answered(folders, vec![target.clone()], at).await
        }
        Err(refused) => Err(refused),
    };
    if let Err(refused) = landing {
        return refused.into_response();
    }

    let target_label = dux_core::home_path::shorten_home(&target);
    // Filesystem write off the reactor (the browse precedent). `create_dir`, not
    // `create_dir_all`: the picker only navigates existing directories.
    let result = tokio::task::spawn_blocking(move || {
        std::fs::create_dir(&target).map(|()| target.to_string_lossy().to_string())
    })
    .await;

    match result {
        Ok(Ok(path)) => Json(MkdirReply { path }).into_response(),
        Ok(Err(err)) => match err.kind() {
            // Measured: AlreadyExists covers an existing dir, file, dangling
            // symlink, and symlink-to-dir, with no follow-through.
            std::io::ErrorKind::AlreadyExists => Answer::prose(
                Reason::Refused,
                Prose::new()
                    .text("A file or folder named ")
                    .name(&name)
                    .text(" already exists there. Choose another name and try again."),
            )
            .into_response(),
            std::io::ErrorKind::NotFound => Answer::prose(
                Reason::Unknown,
                Prose::new()
                    .text("The parent folder ")
                    .name(dux_core::home_path::shorten_home(std::path::Path::new(
                        &parent,
                    )))
                    .text(" no longer exists. Choose another folder and try again."),
            )
            .subject(Subject::Folder)
            .into_response(),
            _ => {
                let field = if std::path::Path::new(&parent)
                    .components()
                    .any(|c| c.as_os_str().len() > 255)
                {
                    "parent"
                } else {
                    "name"
                };
                from_io_at(
                    &err,
                    Subject::Folder,
                    "create the folder",
                    Some(&target_label),
                    Some(field),
                )
                .into_response()
            }
        },
        Err(e) => task_failed("create the folder", &e).into_response(),
    }
}

/// The agent-name reply: a freshly generated pet name.
#[derive(Serialize)]
struct AgentNameReply {
    name: String,
}

async fn agent_name(State(_state): State<AppState>) -> Response {
    // Pure, fast, and self-contained: answer directly without round-tripping
    // through the engine thread.
    let name = dux_core::git::docker_style_name();
    Json(AgentNameReply { name }).into_response()
}

/// `GET /api/v1/standalone-agent/project-shortcuts`: core's own shortcut rows for
/// the New standalone agent picker, built off the reactor and off the engine thread.
async fn standalone_project_shortcuts(State(state): State<AppState>) -> Response {
    let inputs = match state.engine.standalone_shortcut_inputs().await {
        Ok(inputs) => inputs,
        Err(unanswered) => return unanswered.into_response(),
    };
    let built = tokio::task::spawn_blocking(move || {
        dux_core::standalone_shortcuts::project_shortcuts(&inputs)
    })
    .await;
    match built {
        Ok(list) => Json(list).into_response(),
        Err(e) => task_failed("list the project shortcuts", &e).into_response(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use axum::body::to_bytes;
    use axum::http::{Request, StatusCode};
    use tower::ServiceExt;

    use crate::test_support::router_no_auth;

    /// Percent-encode the bytes a directory path could carry in a query value so a
    /// space or other reserved char does not corrupt the request line. Small,
    /// dependency-free (the crate has no urlencoding dep).
    fn encode(s: &str) -> String {
        let mut out = String::new();
        for b in s.bytes() {
            match b {
                b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' | b'/' => {
                    out.push(char::from(b));
                }
                _ => {
                    use std::fmt::Write as _;
                    write!(out, "%{b:02X}").expect("writing to a String cannot fail");
                }
            }
        }
        out
    }

    #[tokio::test]
    async fn browse_lists_a_directory_and_echoes_the_resolved_path() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::create_dir(dir.path().join("alpha")).unwrap();
        std::fs::create_dir(dir.path().join("beta")).unwrap();
        let path = dir.path().to_string_lossy().to_string();

        let (_tmp, app) = router_no_auth();
        let resp = app
            .oneshot(
                Request::builder()
                    .uri(format!("/api/v1/browse?path={}", encode(&path)))
                    .body(axum::body::Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(resp.status(), StatusCode::OK);
        let bytes = to_bytes(resp.into_body(), usize::MAX).await.unwrap();
        let value: serde_json::Value = serde_json::from_slice(&bytes).unwrap();
        assert_eq!(value["path"], path);
        let labels: Vec<&str> = value["entries"]
            .as_array()
            .unwrap()
            .iter()
            .map(|e| e["label"].as_str().unwrap())
            .collect();
        assert!(labels.contains(&"alpha/"));
        assert!(labels.contains(&"beta/"));

        // The parent ("../") row carries is_parent == true; the real child
        // directories carry is_parent == false. This is the typed flag the web
        // picker branches on rather than matching the "../" label string.
        let entries = value["entries"].as_array().unwrap();
        let parent = entries
            .iter()
            .find(|e| e["label"] == "../")
            .expect("a parent row is synthesized");
        assert_eq!(parent["is_parent"], true);
        let alpha = entries
            .iter()
            .find(|e| e["label"] == "alpha/")
            .expect("alpha is listed");
        assert_eq!(alpha["is_parent"], false);
    }

    /// The no-path browse of an engine whose `defaults.start_directory` is `start`.
    async fn browse_with_start_directory(start: &str) -> serde_json::Value {
        let cfg_root = dux_core::test_scratch::ScratchDir::new();
        // Minimal config: only set the one key under test; everything else defaults.
        std::fs::write(
            cfg_root.path().join("config.toml"),
            format!("[defaults]\nstart_directory = \"{start}\"\n"),
        )
        .unwrap();

        let paths = crate::test_support::test_paths(cfg_root.path());
        std::fs::create_dir_all(&paths.worktrees_root).unwrap();
        let engine = crate::test_support::bootstrap_test_engine(&paths).unwrap();
        let (handle, _join) = crate::test_support::spawn_test_engine(engine);
        let app = crate::server::router(handle);

        let resp = ASSERT_OFF_EVENT_LOOP
            .scope(
                (),
                app.oneshot(
                    Request::builder()
                        .uri("/api/v1/browse")
                        .body(axum::body::Body::empty())
                        .unwrap(),
                ),
            )
            .await
            .unwrap();
        assert_eq!(resp.status(), StatusCode::OK);
        let bytes = to_bytes(resp.into_body(), usize::MAX).await.unwrap();
        serde_json::from_slice(&bytes).unwrap()
    }

    /// With `path` omitted, the picker must open at the configured
    /// `defaults.start_directory` (resolved through the live engine), not `$HOME`.
    /// This is the web side of the start-directory wiring (the TUI already honored
    /// it). A relative setting is answered as the absolute folder it means, because
    /// clients join a folder name onto this answer and the server wants absolute
    /// destinations.
    #[tokio::test]
    async fn browse_without_a_path_opens_the_configured_start_directory() {
        let start = tempfile::tempdir().unwrap();
        std::fs::create_dir(start.path().join("alpha")).unwrap();
        let start_path = start.path().to_string_lossy().to_string();

        let value = browse_with_start_directory(&start_path).await;
        assert_eq!(
            value["path"],
            start
                .path()
                .canonicalize()
                .unwrap()
                .to_string_lossy()
                .as_ref()
        );
        let labels: Vec<&str> = value["entries"]
            .as_array()
            .unwrap()
            .iter()
            .map(|e| e["label"].as_str().unwrap())
            .collect();
        assert!(labels.contains(&"alpha/"));

        let value = browse_with_start_directory(".").await;
        let here = std::env::current_dir().unwrap().canonicalize().unwrap();
        assert_eq!(value["path"], here.to_string_lossy().as_ref());
    }

    /// The shortcut rows reach the browser ready-made: the route serializes
    /// core's own list, state, reason and caption included, so the browser has
    /// nothing left to decide.
    #[tokio::test]
    async fn the_project_shortcuts_arrive_ready_to_render() {
        let project = |id: &str, path: &std::path::Path| dux_core::model::Project {
            id: id.to_string(),
            name: format!("{id}-name"),
            path: path.to_string_lossy().into_owned(),
            explicit_default_provider: None,
            default_provider: dux_core::model::ProviderKind::new("claude"),
            leading_branch: None,
            auto_reopen_agents: None,
            startup_command: None,
            env: std::collections::BTreeMap::new(),
            current_branch: String::new(),
            branch_status: dux_core::model::ProjectBranchStatus::Unknown,
            path_missing: false,
            created_at: None,
        };
        let tmp = dux_core::test_scratch::ScratchDir::new();
        let folders = dux_core::test_scratch::ScratchDir::new();
        let here = folders.path().join("here");
        std::fs::create_dir(&here).unwrap();
        let gone = folders.path().join("gone");
        let taken = folders.path().join("taken");
        std::fs::create_dir(&taken).unwrap();
        let worktree = folders.path().join("worktree");
        std::fs::create_dir(&worktree).unwrap();
        let mut engine = crate::test_support::unstarted_test_engine(tmp.path());
        engine.projects.push(project("here", &here));
        engine.projects.push(project("gone", &gone));
        engine.projects.push(project("taken", &taken));
        engine.projects.push(project("worktree", &worktree));
        // A standalone agent in one project's folder, and a managed agent
        // whose working copy is another's (a project added from a worktree).
        let mut standalone = crate::test_support::sample_agent("standalone");
        standalone.workspace = dux_core::model::AgentWorkspace::Folder(
            dux_core::model::FolderWorkspace::chosen(taken.to_string_lossy().into_owned()),
        );
        engine.sessions.push(standalone);
        let mut managed = crate::test_support::sample_agent("managed");
        if let dux_core::model::AgentWorkspace::Managed(workspace) = &mut managed.workspace {
            workspace.worktree_path = worktree.to_string_lossy().into_owned();
        }
        engine.sessions.push(managed);
        let (handle, _join) = crate::test_support::spawn_test_engine(engine);

        let resp = crate::server::router(handle)
            .oneshot(
                Request::builder()
                    .uri("/api/v1/standalone-agent/project-shortcuts")
                    .body(axum::body::Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(resp.status(), StatusCode::OK);
        let bytes = to_bytes(resp.into_body(), usize::MAX).await.unwrap();
        let value: serde_json::Value = serde_json::from_slice(&bytes).unwrap();

        assert_eq!(value["caption"], dux_core::standalone_shortcuts::CAPTION);
        let rows = value["rows"].as_array().unwrap();
        assert_eq!(rows.len(), 4);
        assert_eq!(rows[0]["project_id"], "here");
        assert_eq!(rows[0]["name"], "here-name");
        assert_eq!(rows[0]["path"], here.to_string_lossy().as_ref());
        assert!(rows[0]["folder_label"].is_string());
        assert_eq!(rows[0]["state"], "available");
        assert!(rows[0]["reason"].is_null());
        assert_eq!(rows[1]["state"], "folder_missing");
        assert_eq!(rows[1]["reason"], "folder missing");
        assert_eq!(rows[2]["state"], "already_has_standalone_agent");
        assert_eq!(rows[2]["reason"], "already has a standalone agent");
        assert_eq!(rows[3]["state"], "already_has_agent");
        assert_eq!(rows[3]["reason"], "already has an agent");
    }

    fn header<'a>(resp: &'a axum::response::Response, name: &str) -> Option<&'a str> {
        resp.headers().get(name).and_then(|v| v.to_str().ok())
    }

    async fn read_json(resp: axum::response::Response) -> serde_json::Value {
        let bytes = to_bytes(resp.into_body(), usize::MAX).await.unwrap();
        serde_json::from_slice(&bytes).unwrap_or_else(|e| {
            panic!(
                "expected JSON body ({e}): {:?}",
                String::from_utf8_lossy(&bytes)
            )
        })
    }

    #[tokio::test]
    async fn browse_rejects_an_overlong_path() {
        let (_tmp, app) = router_no_auth();
        let resp = app
            .oneshot(
                Request::builder()
                    .uri(format!(
                        "/api/v1/browse?path={}",
                        "x".repeat(MAX_PATH_LEN + 1)
                    ))
                    .body(axum::body::Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(resp.status(), StatusCode::BAD_REQUEST);
        assert_eq!(
            header(&resp, dux_core::answer::REASON_HEADER),
            Some("invalid")
        );
        assert_eq!(
            header(&resp, dux_core::client::stated::FIELD_HEADER),
            Some("path")
        );
        let body = read_json(resp).await;
        assert_eq!(body["error"], "invalid");
        assert!(body["message"].as_str().is_some_and(|m| m.ends_with('.')));
    }

    async fn post_mkdir(app: axum::Router, parent: &str, name: &str) -> axum::response::Response {
        app.oneshot(
            Request::builder()
                .method("POST")
                .uri("/api/v1/browse/mkdir")
                .header("content-type", "application/json")
                .body(axum::body::Body::from(
                    serde_json::json!({ "parent": parent, "name": name }).to_string(),
                ))
                .unwrap(),
        )
        .await
        .unwrap()
    }

    #[tokio::test]
    async fn mkdir_creates_a_folder_and_returns_its_path() {
        let dir = tempfile::tempdir().unwrap();
        let parent = dir.path().to_string_lossy().to_string();
        let (_tmp, app) = router_no_auth();
        let resp = post_mkdir(app, &parent, "projects").await;
        assert_eq!(resp.status(), StatusCode::OK);
        let bytes = to_bytes(resp.into_body(), usize::MAX).await.unwrap();
        let value: serde_json::Value = serde_json::from_slice(&bytes).unwrap();
        let created = value["path"].as_str().unwrap();
        assert_eq!(created, dir.path().join("projects").to_string_lossy());
        assert!(dir.path().join("projects").is_dir());
    }

    #[tokio::test]
    async fn mkdir_rejects_malformed_names_and_parents() {
        // Catches traversal-by-name, cwd-relative writes, and invisible
        // dot-folders (the picker hides them).
        let dir = tempfile::tempdir().unwrap();
        let parent = dir.path().to_string_lossy().to_string();
        for bad_name in ["a/b", ".", "..", ".hidden", ""] {
            let (_tmp, app) = router_no_auth();
            let resp = post_mkdir(app, &parent, bad_name).await;
            assert_eq!(
                resp.status(),
                StatusCode::BAD_REQUEST,
                "name {bad_name:?} must be rejected"
            );
            assert_eq!(
                header(&resp, dux_core::answer::REASON_HEADER),
                Some("invalid"),
                "name {bad_name:?}"
            );
            assert_eq!(
                header(&resp, dux_core::client::stated::FIELD_HEADER),
                Some("name"),
                "name {bad_name:?}"
            );
            let body = read_json(resp).await;
            assert_eq!(body["error"], "invalid", "name {bad_name:?}");
        }
        let (_tmp, app) = router_no_auth();
        let resp = post_mkdir(app, "relative/parent", "ok").await;
        assert_eq!(
            resp.status(),
            StatusCode::BAD_REQUEST,
            "a relative parent must be rejected"
        );
        assert_eq!(
            header(&resp, dux_core::answer::REASON_HEADER),
            Some("invalid")
        );
        assert_eq!(
            header(&resp, dux_core::client::stated::FIELD_HEADER),
            Some("parent")
        );
        let body = read_json(resp).await;
        assert_eq!(body["error"], "invalid");
        assert!(
            std::fs::read_dir(dir.path()).unwrap().next().is_none(),
            "no rejected request may have created anything"
        );
    }

    /// Create a real directory whose absolute path is exactly `target_len`
    /// characters, nesting components that each stay well inside the 255-byte
    /// name limit.
    #[cfg(target_os = "linux")]
    fn deep_dir(base: &std::path::Path, target_len: usize) -> std::path::PathBuf {
        let mut remaining = target_len - base.to_string_lossy().chars().count();
        // Every component costs one separator plus its own length, so pick a
        // final component that leaves a whole number of 100-char ones.
        let mut last = (remaining - 1) % 101;
        if last == 0 {
            last = 101;
        }
        let mut path = base.to_path_buf();
        remaining -= 1 + last;
        while remaining > 0 {
            path.push("d".repeat(100));
            remaining -= 101;
        }
        path.push("d".repeat(last));
        assert_eq!(path.to_string_lossy().chars().count(), target_len);
        std::fs::create_dir_all(&path).unwrap();
        path
    }

    #[tokio::test]
    async fn mkdir_rejects_a_join_that_overruns_the_path_cap() {
        // Catches the gap between the two bounded strings: a parent inside the
        // cap plus a name inside its own limit can still join into a path the
        // inspect route would refuse to look at. The route checks the strings
        // before it touches the filesystem, so the parent need not exist,
        // which keeps this on every platform (macOS cannot make a folder this
        // long: its PATH_MAX is 1024).
        let parent = format!("/{}", "p".repeat(MAX_PATH_LEN - 7));
        assert_eq!(parent.chars().count(), MAX_PATH_LEN - 6);

        let (_tmp, app) = router_no_auth();
        let resp = post_mkdir(app, &parent, &"n".repeat(32)).await;
        assert_eq!(resp.status(), StatusCode::BAD_REQUEST);
        assert_eq!(
            header(&resp, dux_core::answer::REASON_HEADER),
            Some("invalid")
        );
        assert_eq!(
            header(&resp, dux_core::client::stated::FIELD_HEADER),
            Some("name")
        );
        let body = read_json(resp).await;
        assert_eq!(body["error"], "invalid");
        assert!(
            body["message"]
                .as_str()
                .is_some_and(|m| m.contains("full path") && m.ends_with('.')),
            "{body}"
        );
    }

    // Linux only: the fixture is a real folder just under the 4096-character
    // cap, and macOS refuses any path longer than its PATH_MAX of 1024, so the
    // folder cannot be made there. The cap's refusal runs on macOS in
    // `mkdir_rejects_a_join_that_overruns_the_path_cap`, and an ordinary
    // create in `mkdir_creates_a_folder_and_returns_its_path`.
    #[cfg(target_os = "linux")]
    #[tokio::test]
    async fn mkdir_under_a_parent_near_the_path_cap_creates_a_name_the_join_can_carry() {
        let dir = tempfile::tempdir().unwrap();
        let deep = deep_dir(dir.path(), MAX_PATH_LEN - 6);
        let parent = deep.to_string_lossy().to_string();

        let (_tmp, app) = router_no_auth();
        let resp = post_mkdir(app, &parent, &"n".repeat(32)).await;
        assert_eq!(resp.status(), StatusCode::BAD_REQUEST);
        assert!(
            !deep.join("n".repeat(32)).exists(),
            "a refused join must create nothing"
        );

        let (_tmp, app) = router_no_auth();
        let resp = post_mkdir(app, &parent, "ok").await;
        assert_eq!(resp.status(), StatusCode::OK);
        assert!(deep.join("ok").is_dir());
    }

    #[tokio::test]
    async fn mkdir_refuses_existing_and_reports_missing_parent_as_unknown_folder() {
        // Catches clobbering: an existing entry (dir or file) is 422 refused, never
        // an overwrite; a vanished parent is 404 unknown/folder, not a create_dir_all.
        let dir = tempfile::tempdir().unwrap();
        let parent = dir.path().to_string_lossy().to_string();
        std::fs::create_dir(dir.path().join("taken")).unwrap();
        std::fs::write(dir.path().join("file"), b"x").unwrap();

        let (_tmp, app) = router_no_auth();
        let resp = post_mkdir(app, &parent, "taken").await;
        assert_eq!(resp.status(), StatusCode::UNPROCESSABLE_ENTITY);
        assert_eq!(
            header(&resp, dux_core::answer::REASON_HEADER),
            Some("refused")
        );
        let body = read_json(resp).await;
        assert_eq!(body["error"], "refused");
        assert!(
            body["segments"]
                .as_array()
                .is_some_and(|segs| segs.iter().any(|s| s["name"] == "taken")),
            "{body}"
        );

        let (_tmp, app) = router_no_auth();
        let resp = post_mkdir(app, &parent, "file").await;
        assert_eq!(resp.status(), StatusCode::UNPROCESSABLE_ENTITY);
        assert_eq!(
            header(&resp, dux_core::answer::REASON_HEADER),
            Some("refused")
        );
        assert_eq!(std::fs::read(dir.path().join("file")).unwrap(), b"x");

        let missing = dir.path().join("gone").to_string_lossy().to_string();
        let (_tmp, app) = router_no_auth();
        let resp = post_mkdir(app, &missing, "child").await;
        assert_eq!(resp.status(), StatusCode::NOT_FOUND);
        assert_eq!(
            header(&resp, dux_core::answer::REASON_HEADER),
            Some("unknown")
        );
        assert_eq!(
            header(&resp, dux_core::answer::SUBJECT_HEADER),
            Some("folder")
        );
        let body = read_json(resp).await;
        assert_eq!(body["error"], "unknown");
        assert!(
            body["segments"]
                .as_array()
                .is_some_and(|segs| segs.iter().any(|s| s["name"].is_string())),
            "{body}"
        );
    }

    #[tokio::test]
    async fn mkdir_in_a_read_only_parent_answers_500_failed() {
        use std::os::unix::fs::PermissionsExt;

        if rustix::process::geteuid().is_root() {
            return;
        }
        let dir = tempfile::tempdir().unwrap();
        let locked = dir.path().join("locked");
        std::fs::create_dir(&locked).unwrap();
        std::fs::set_permissions(&locked, std::fs::Permissions::from_mode(0o555)).unwrap();

        let (_tmp, app) = router_no_auth();
        let resp = post_mkdir(app, &locked.to_string_lossy(), "child").await;
        std::fs::set_permissions(&locked, std::fs::Permissions::from_mode(0o755)).unwrap();

        assert_eq!(resp.status(), StatusCode::INTERNAL_SERVER_ERROR);
        assert_eq!(
            header(&resp, dux_core::answer::REASON_HEADER),
            Some("failed")
        );
        let body = read_json(resp).await;
        assert_eq!(body["error"], "failed");
        let expected_chip = dux_core::home_path::shorten_home(&locked.join("child"));
        assert!(
            body["segments"]
                .as_array()
                .is_some_and(|segs| segs.iter().any(|s| s["name"] == expected_chip)),
            "mkdir disk failure must name {expected_chip} as a chip: {body}"
        );
    }

    #[tokio::test]
    async fn mkdir_with_a_parent_segment_too_long_for_disk_answers_400_invalid_with_parent_field() {
        let dir = tempfile::tempdir().unwrap();
        let too_long_parent = dir.path().join("a".repeat(300));
        let (_tmp, app) = router_no_auth();
        let resp = post_mkdir(app, &too_long_parent.to_string_lossy(), "child").await;
        assert_eq!(resp.status(), StatusCode::BAD_REQUEST);
        assert_eq!(
            header(&resp, dux_core::answer::REASON_HEADER),
            Some("invalid")
        );
        assert_eq!(
            header(&resp, dux_core::client::stated::FIELD_HEADER),
            Some("parent")
        );
        assert_eq!(read_json(resp).await["error"], "invalid");
    }

    #[tokio::test]
    async fn malformed_browse_query_and_mkdir_body_answer_400_invalid() {
        let (_tmp, app) = router_no_auth();
        let resp = app
            .clone()
            .oneshot(
                Request::builder()
                    .uri("/api/v1/browse?path=a&path=b")
                    .body(axum::body::Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(resp.status(), StatusCode::BAD_REQUEST);
        assert_eq!(
            header(&resp, dux_core::answer::REASON_HEADER),
            Some("invalid")
        );
        assert_eq!(read_json(resp).await["error"], "invalid");

        let resp = app
            .oneshot(
                Request::builder()
                    .method("POST")
                    .uri("/api/v1/browse/mkdir")
                    .header("content-type", "application/json")
                    .body(axum::body::Body::from("{not json"))
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(resp.status(), StatusCode::BAD_REQUEST);
        assert_eq!(
            header(&resp, dux_core::answer::REASON_HEADER),
            Some("invalid")
        );
        assert_eq!(read_json(resp).await["error"], "invalid");
    }

    #[tokio::test]
    async fn project_shortcuts_with_a_stopped_engine_answers_503_not_sent() {
        let tmp = dux_core::test_scratch::ScratchDir::new();
        let engine = crate::test_support::unstarted_test_engine(tmp.path());
        let (handle, join) = crate::test_support::spawn_test_engine(engine);
        let app = crate::server::router(handle.clone());
        handle.shutdown().await;
        let _ = join.join();

        let resp = app
            .oneshot(
                Request::builder()
                    .uri("/api/v1/standalone-agent/project-shortcuts")
                    .body(axum::body::Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(resp.status(), StatusCode::SERVICE_UNAVAILABLE);
        assert_eq!(
            header(&resp, dux_core::answer::REASON_HEADER),
            Some("not-sent")
        );
        assert_eq!(read_json(resp).await["error"], "not-sent");
    }

    #[tokio::test]
    async fn mkdir_with_a_mismatched_origin_is_403() {
        // Catches cross-site directory creation: the new POST must sit inside
        // the layered `rest_mutation_origin_check`.
        let dir = dux_core::test_scratch::ScratchDir::new();
        let parent = dir.path().to_string_lossy().to_string();
        let tmp = dux_core::test_scratch::ScratchDir::new();
        let handle = crate::test_support::test_engine_handle(tmp.path());
        let app = crate::server::build_app(
            handle,
            axum::Router::new(),
            crate::server::RouterParams::plain_http(),
        );
        let resp = app
            .oneshot(
                Request::builder()
                    .method("POST")
                    .uri("/api/v1/browse/mkdir")
                    .header("Host", "localhost")
                    .header("Origin", "http://evil.example.com")
                    .header("content-type", "application/json")
                    .body(axum::body::Body::from(
                        serde_json::json!({ "parent": parent, "name": "pwned" }).to_string(),
                    ))
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(resp.status(), StatusCode::FORBIDDEN);
        assert!(
            !dir.path().join("pwned").exists(),
            "the cross-origin request must not have created anything"
        );
    }

    #[tokio::test]
    async fn agent_name_returns_a_hyphenated_pet_name() {
        let (_tmp, app) = router_no_auth();
        let resp = app
            .oneshot(
                Request::builder()
                    .uri("/api/v1/agent-name")
                    .body(axum::body::Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(resp.status(), StatusCode::OK);
        let bytes = to_bytes(resp.into_body(), usize::MAX).await.unwrap();
        let value: serde_json::Value = serde_json::from_slice(&bytes).unwrap();
        assert!(value["name"].as_str().unwrap().contains('-'));
    }
}
