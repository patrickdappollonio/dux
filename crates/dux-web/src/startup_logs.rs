//! REST reads for startup-command logs. Each run of a project's startup command
//! writes a timestamped `.log` file under
//! `{dux_root}/startup-command-logs/{project_id}/{session_id}/`; these GETs list
//! those files and return a chosen file's contents.
//!
//! Both scopes of `dux_core::startup::StartupCommandLogScope` are served: the
//! agent scope at `/api/v1/sessions/:id/startup-logs` and its `/content`, and
//! the project scope at `/api/v1/projects/:id/startup-logs` and its `/content`,
//! spanning every session. `name` must be one of the listed files (the traversal
//! guard); an empty or absent one returns the newest. Both handlers hand the
//! scope to `dux_core::startup::list_logs_for_scope`, which owns the directories,
//! and run the listing and read off the async reactor.

use axum::{
    Json, Router,
    extract::State,
    response::{IntoResponse, Response},
    routing::get,
};
use serde::{Deserialize, Serialize};

use dux_core::answer::{Reason, Subject};
use dux_core::config::DuxPaths;
use dux_core::prose::Prose;
use dux_core::startup::StartupCommandLogScope;

use crate::answer::{self, Answer};
use crate::rest_common::{
    DuxPath as AxumPath, DuxQuery, id_within_bound, unknown_project, unknown_session,
};
use crate::server::AppState;

/// The startup-command-log read routes.
pub fn routes() -> Router<AppState> {
    Router::new()
        .route("/api/v1/sessions/{id}/startup-logs", get(list_startup_logs))
        .route(
            "/api/v1/sessions/{id}/startup-logs/content",
            get(read_startup_log),
        )
        .route(
            "/api/v1/projects/{id}/startup-logs",
            get(list_project_startup_logs),
        )
        .route(
            "/api/v1/projects/{id}/startup-logs/content",
            get(read_project_startup_log),
        )
}

/// One log file in the listing: its file name and last-modified time (RFC 3339).
#[derive(Serialize)]
struct StartupLogEntryView {
    name: String,
    modified_at: Option<String>,
}

/// A log file's name + full contents (the pre-loaded newest, or a requested one).
#[derive(Serialize)]
struct StartupLogContentView {
    name: String,
    content: String,
}

/// The list response: every log file newest first, with the newest one's contents
/// pre-loaded; `selected` is `None` only when there are no logs.
#[derive(Serialize)]
struct StartupLogsReply {
    entries: Vec<StartupLogEntryView>,
    selected: Option<StartupLogContentView>,
}

async fn list_startup_logs(
    State(state): State<AppState>,
    AxumPath(id): AxumPath<String>,
) -> Response {
    if !id_within_bound(&id) {
        return unknown_session();
    }
    match state.engine.session_startup_log_context(id.clone()).await {
        Err(unanswered) => unanswered.into_response(),
        Ok(None) => unknown_session(),
        Ok(Some((paths, Some(project_id)))) => {
            let scope = StartupCommandLogScope::Agent {
                project_id,
                session_id: id,
            };
            listed_logs(paths, scope).await
        }
        // A standalone agent has no project and so no startup command to log.
        Ok(Some((_, None))) => Json(StartupLogsReply {
            entries: Vec::new(),
            selected: None,
        })
        .into_response(),
    }
}

#[derive(Deserialize)]
struct ContentQuery {
    /// The log file name to read; empty/absent returns the newest log.
    #[serde(default)]
    name: String,
}

fn unknown_startup_log(name: &str) -> Response {
    if name.is_empty() {
        answer::unknown(Subject::StartupLog).into_response()
    } else {
        Answer::prose(
            Reason::Unknown,
            Prose::new()
                .text("There is no startup command log named ")
                .name(name)
                .text(". Refresh the list to see what exists now."),
        )
        .subject(Subject::StartupLog)
        .into_response()
    }
}

/// `scope`'s logs newest first with the newest one's contents, read off the
/// runtime.
async fn listed_logs(paths: DuxPaths, scope: StartupCommandLogScope) -> Response {
    match tokio::task::spawn_blocking(move || collect_logs(&paths, scope)).await {
        Ok(Ok(reply)) => Json(reply).into_response(),
        Ok(Err(message)) => Answer::new(Reason::Failed, message).into_response(),
        Err(error) => answer::task_failed("list startup command logs", &error).into_response(),
    }
}

/// `scope`'s log named `name`, or its newest when it names none, read off the
/// runtime.
async fn named_log(paths: DuxPaths, scope: StartupCommandLogScope, name: String) -> Response {
    let requested = name.clone();
    match tokio::task::spawn_blocking(move || read_named_log(&paths, scope, &name)).await {
        Ok(Ok(Some(reply))) => Json(reply).into_response(),
        Ok(Ok(None)) => unknown_startup_log(&requested),
        Ok(Err(message)) => Answer::new(Reason::Failed, message).into_response(),
        Err(error) => answer::task_failed("read the startup command log", &error).into_response(),
    }
}

async fn read_startup_log(
    State(state): State<AppState>,
    AxumPath(id): AxumPath<String>,
    DuxQuery(query): DuxQuery<ContentQuery>,
) -> Response {
    if !id_within_bound(&id) {
        return unknown_session();
    }
    match state.engine.session_startup_log_context(id.clone()).await {
        Err(unanswered) => unanswered.into_response(),
        Ok(None) => unknown_session(),
        Ok(Some((paths, Some(project_id)))) => {
            let scope = StartupCommandLogScope::Agent {
                project_id,
                session_id: id,
            };
            named_log(paths, scope, query.name).await
        }
        // A standalone agent has no project and so no startup command to log.
        Ok(Some((_, None))) => unknown_startup_log(&query.name),
    }
}

async fn list_project_startup_logs(
    State(state): State<AppState>,
    AxumPath(id): AxumPath<String>,
) -> Response {
    if !id_within_bound(&id) {
        return unknown_project();
    }
    match state.engine.project_startup_log_context(id.clone()).await {
        Err(unanswered) => unanswered.into_response(),
        Ok(None) => unknown_project(),
        Ok(Some(paths)) => {
            let scope = StartupCommandLogScope::Project { project_id: id };
            listed_logs(paths, scope).await
        }
    }
}

async fn read_project_startup_log(
    State(state): State<AppState>,
    AxumPath(id): AxumPath<String>,
    DuxQuery(query): DuxQuery<ContentQuery>,
) -> Response {
    if !id_within_bound(&id) {
        return unknown_project();
    }
    match state.engine.project_startup_log_context(id.clone()).await {
        Err(unanswered) => unanswered.into_response(),
        Ok(None) => unknown_project(),
        Ok(Some(paths)) => {
            let scope = StartupCommandLogScope::Project { project_id: id };
            named_log(paths, scope, query.name).await
        }
    }
}

/// The client-facing failure: only `root_cause()` and a prefix, so no absolute path
/// under the dux root reaches the browser. The full chain still reaches `dux.log`
/// from the code that logs these failures.
fn listing_failed(e: &anyhow::Error) -> String {
    dux_core::logger::warn(&format!("could not list startup command logs: {e:#}"));
    format!(
        "Could not list this project's startup command logs: {}. Check the log directory and try \
         again; dux's log has the details.",
        e.root_cause()
    )
}

/// The read half of [`listing_failed`], for one log file. See its docs.
fn read_failed(e: &anyhow::Error) -> String {
    dux_core::logger::warn(&format!("could not read startup command log: {e:#}"));
    format!(
        "Could not read the startup command log: {}. Try again; dux's log has the details.",
        e.root_cause()
    )
}

/// List `scope`'s logs newest first and pre-load the newest file's contents;
/// `Err` is the user-facing sentence when the listing or that read fails.
fn collect_logs(
    paths: &DuxPaths,
    scope: StartupCommandLogScope,
) -> Result<StartupLogsReply, String> {
    let entries =
        dux_core::startup::list_logs_for_scope(paths, scope).map_err(|e| listing_failed(&e))?;
    let selected = match entries.first() {
        Some(entry) => Some(StartupLogContentView {
            name: entry.display_name.clone(),
            content: dux_core::startup::read_log(&entry.path).map_err(|e| read_failed(&e))?,
        }),
        None => None,
    };
    let entries = entries
        .into_iter()
        .map(|entry| StartupLogEntryView {
            name: entry.display_name,
            modified_at: entry.modified_at.map(|t| t.to_rfc3339()),
        })
        .collect();
    Ok(StartupLogsReply { entries, selected })
}

/// Read one of `scope`'s logs by file `name`, empty meaning the newest. `Ok(None)`
/// when `name` matches no listed file, which keeps reads inside the scope's own
/// directories; a duplicate name resolves to the newest in the listing.
fn read_named_log(
    paths: &DuxPaths,
    scope: StartupCommandLogScope,
    name: &str,
) -> Result<Option<StartupLogContentView>, String> {
    let entries =
        dux_core::startup::list_logs_for_scope(paths, scope).map_err(|e| listing_failed(&e))?;
    let entry = if name.is_empty() {
        entries.first()
    } else {
        entries.iter().find(|entry| entry.display_name == name)
    };
    match entry {
        None => Ok(None),
        Some(entry) => Ok(Some(StartupLogContentView {
            name: entry.display_name.clone(),
            content: dux_core::startup::read_log(&entry.path).map_err(|e| read_failed(&e))?,
        })),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use axum::body::to_bytes;
    use axum::http::{Request, StatusCode};
    use tower::ServiceExt;

    use crate::test_support::{router_no_auth, test_paths};

    /// Write two log files (an older and a newer) for project `p1` / session `s1`.
    /// Returns the newest file's name so assertions can target it.
    fn seed_two_logs(paths: &DuxPaths) -> String {
        let dir = dux_core::startup::agent_log_dir(paths, "p1", "s1");
        std::fs::create_dir_all(&dir).unwrap();
        // Lexicographically ordered, timestamp-style names; the listing sorts by
        // mtime then path, so the higher-stamped file is "newest".
        std::fs::write(dir.join("20260101T000000Z-feat.log"), "old run").unwrap();
        let newest = "20260102T000000Z-feat.log";
        std::fs::write(dir.join(newest), "newest run output").unwrap();
        newest.to_string()
    }

    #[test]
    fn collect_logs_lists_newest_first_and_preloads_selected() {
        let tmp = dux_core::test_scratch::ScratchDir::new();
        let paths = test_paths(tmp.path());
        let newest = seed_two_logs(&paths);

        let reply = collect_logs(&paths, agent_scope("s1")).expect("collect");
        assert_eq!(reply.entries.len(), 2);
        assert_eq!(reply.entries[0].name, newest, "newest must sort first");
        let selected = reply.selected.expect("selected newest");
        assert_eq!(selected.name, newest);
        assert_eq!(selected.content, "newest run output");
    }

    #[test]
    fn collect_logs_empty_returns_no_entries_and_no_selection() {
        let tmp = dux_core::test_scratch::ScratchDir::new();
        let paths = test_paths(tmp.path());
        let reply = collect_logs(&paths, agent_scope("s1")).expect("collect");
        assert!(reply.entries.is_empty());
        assert!(reply.selected.is_none());
    }

    #[test]
    fn read_named_log_returns_requested_file() {
        let tmp = dux_core::test_scratch::ScratchDir::new();
        let paths = test_paths(tmp.path());
        seed_two_logs(&paths);

        let reply = read_named_log(&paths, agent_scope("s1"), "20260101T000000Z-feat.log")
            .expect("read")
            .expect("found");
        assert_eq!(reply.name, "20260101T000000Z-feat.log");
        assert_eq!(reply.content, "old run");
    }

    #[test]
    fn read_named_log_empty_name_returns_newest() {
        let tmp = dux_core::test_scratch::ScratchDir::new();
        let paths = test_paths(tmp.path());
        let newest = seed_two_logs(&paths);
        let reply = read_named_log(&paths, agent_scope("s1"), "")
            .expect("read")
            .expect("found");
        assert_eq!(reply.name, newest);
        assert_eq!(reply.content, "newest run output");
    }

    #[test]
    fn read_named_log_rejects_unknown_or_traversal_name() {
        let tmp = dux_core::test_scratch::ScratchDir::new();
        let paths = test_paths(tmp.path());
        seed_two_logs(&paths);
        // A name not among the listed files (including a traversal attempt) yields
        // None: the membership check keeps reads inside the agent's log dir.
        assert!(
            read_named_log(&paths, agent_scope("s1"), "../../etc/passwd")
                .expect("read")
                .is_none()
        );
        assert!(
            read_named_log(&paths, agent_scope("s1"), "nope.log")
                .expect("read")
                .is_none()
        );
    }

    /// Seed one run under project `p1` / session `sid`, named `name`, with an
    /// explicit mtime so the project-scope ordering (which spans directories) is
    /// deterministic rather than dependent on filesystem timestamp resolution.
    fn seed_run(paths: &DuxPaths, session_id: &str, name: &str, body: &str, mtime_secs: u64) {
        let dir = dux_core::startup::agent_log_dir(paths, "p1", session_id);
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join(name);
        std::fs::write(&path, body).unwrap();
        let file = std::fs::File::options().write(true).open(&path).unwrap();
        file.set_modified(
            std::time::SystemTime::UNIX_EPOCH + std::time::Duration::from_secs(mtime_secs),
        )
        .unwrap();
    }

    fn project_scope() -> dux_core::startup::StartupCommandLogScope {
        dux_core::startup::StartupCommandLogScope::Project {
            project_id: "p1".to_string(),
        }
    }

    fn agent_scope(session_id: &str) -> dux_core::startup::StartupCommandLogScope {
        dux_core::startup::StartupCommandLogScope::Agent {
            project_id: "p1".to_string(),
            session_id: session_id.to_string(),
        }
    }

    #[test]
    fn collect_logs_project_scope_spans_every_session_newest_first() {
        let tmp = dux_core::test_scratch::ScratchDir::new();
        let paths = test_paths(tmp.path());
        seed_run(
            &paths,
            "s1",
            "20260101T000000Z-one.log",
            "s1 run",
            1_767_225_600,
        );
        seed_run(
            &paths,
            "s2",
            "20260102T000000Z-two.log",
            "s2 run",
            1_767_312_000,
        );

        let reply = collect_logs(&paths, project_scope()).expect("collect");
        assert_eq!(
            reply
                .entries
                .iter()
                .map(|e| e.name.clone())
                .collect::<Vec<_>>(),
            vec!["20260102T000000Z-two.log", "20260101T000000Z-one.log"],
            "every session's runs are in project scope, newest first"
        );
        let selected = reply.selected.expect("selected newest");
        assert_eq!(selected.name, "20260102T000000Z-two.log");
        assert_eq!(selected.content, "s2 run");
    }

    #[test]
    fn collect_logs_project_scope_empty_returns_no_entries_and_no_selection() {
        let tmp = dux_core::test_scratch::ScratchDir::new();
        let paths = test_paths(tmp.path());
        let reply = collect_logs(&paths, project_scope()).expect("collect");
        assert!(reply.entries.is_empty());
        assert!(reply.selected.is_none());
    }

    #[test]
    fn read_named_log_project_scope_finds_a_run_in_any_session() {
        let tmp = dux_core::test_scratch::ScratchDir::new();
        let paths = test_paths(tmp.path());
        seed_run(
            &paths,
            "s1",
            "20260101T000000Z-one.log",
            "s1 run",
            1_767_225_600,
        );
        seed_run(
            &paths,
            "s2",
            "20260102T000000Z-two.log",
            "s2 run",
            1_767_312_000,
        );

        // A run belonging to a session OTHER than the newest one is reachable in
        // project scope; the agent scope for s2 must not see it.
        let reply = read_named_log(&paths, project_scope(), "20260101T000000Z-one.log")
            .expect("read")
            .expect("found");
        assert_eq!(reply.content, "s1 run");
        assert!(
            read_named_log(&paths, agent_scope("s2"), "20260101T000000Z-one.log")
                .expect("read")
                .is_none(),
            "the agent scope must stay confined to its own session directory"
        );
    }

    #[test]
    fn read_named_log_project_scope_rejects_unknown_or_traversal_name() {
        let tmp = dux_core::test_scratch::ScratchDir::new();
        let paths = test_paths(tmp.path());
        seed_run(
            &paths,
            "s1",
            "20260101T000000Z-one.log",
            "s1 run",
            1_767_225_600,
        );
        for name in [
            "../../etc/passwd",
            "s1/20260101T000000Z-one.log",
            "nope.log",
        ] {
            assert!(
                read_named_log(&paths, project_scope(), name)
                    .expect("read")
                    .is_none(),
                "{name} must not resolve: the membership check is the traversal guard"
            );
        }
    }

    /// KNOWN TRADEOFF, pinned deliberately: a project-scope name is only a file
    /// name, so two sessions that ran in the same second on the same branch name
    /// produce the same wire name. The lookup then resolves to the NEWEST match,
    /// because the listing is newest-first and the search takes the first hit.
    #[test]
    fn read_named_log_project_scope_duplicate_name_resolves_to_the_newest() {
        let tmp = dux_core::test_scratch::ScratchDir::new();
        let paths = test_paths(tmp.path());
        seed_run(
            &paths,
            "s1",
            "20260101T000000Z-dup.log",
            "older dup",
            1_767_225_600,
        );
        seed_run(
            &paths,
            "s2",
            "20260101T000000Z-dup.log",
            "newer dup",
            1_767_312_000,
        );

        let reply = read_named_log(&paths, project_scope(), "20260101T000000Z-dup.log")
            .expect("read")
            .expect("found");
        assert_eq!(reply.content, "newer dup");
    }

    async fn get_answer(
        app: axum::Router,
        uri: &str,
    ) -> (StatusCode, axum::http::HeaderMap, serde_json::Value) {
        let resp = app
            .oneshot(
                Request::builder()
                    .uri(uri)
                    .body(axum::body::Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        let status = resp.status();
        let headers = resp.headers().clone();
        let bytes = to_bytes(resp.into_body(), usize::MAX).await.unwrap();
        let body = serde_json::from_slice(&bytes).unwrap_or_else(|err| {
            panic!(
                "expected JSON answer from {uri} (status {status}), got {:?}: {err}",
                String::from_utf8_lossy(&bytes)
            )
        });
        (status, headers, body)
    }

    fn header_str<'a>(headers: &'a axum::http::HeaderMap, name: &str) -> Option<&'a str> {
        headers.get(name).and_then(|v| v.to_str().ok())
    }

    #[tokio::test]
    async fn unknown_log_and_read_failure_answer_by_scheme() {
        let tmp = dux_core::test_scratch::ScratchDir::new();
        let mut engine = crate::test_support::unstarted_test_engine(tmp.path());
        engine.projects.push(dux_core::model::Project {
            id: "p1".to_string(),
            name: "alpha".to_string(),
            path: tmp.path().join("repo").to_string_lossy().into_owned(),
            explicit_default_provider: None,
            default_provider: dux_core::model::ProviderKind::new("claude"),
            leading_branch: Some("main".to_string()),
            auto_reopen_agents: None,
            startup_command: None,
            env: std::collections::BTreeMap::new(),
            current_branch: "main".to_string(),
            branch_status: dux_core::model::ProjectBranchStatus::Leading,
            path_missing: false,
            created_at: None,
        });
        engine
            .sessions
            .push(crate::test_support::sample_agent("s1"));
        let paths = engine.paths.clone();
        let (handle, _join) = crate::test_support::spawn_test_engine(engine);
        let app = crate::server::router(handle);

        for uri in [
            "/api/v1/sessions/s1/startup-logs/content?name=nope.log",
            "/api/v1/projects/p1/startup-logs/content?name=nope.log",
        ] {
            let (status, headers, body) = get_answer(app.clone(), uri).await;
            assert_eq!(status, StatusCode::NOT_FOUND, "{uri}: {body}");
            assert_eq!(
                header_str(&headers, dux_core::answer::REASON_HEADER),
                Some("unknown"),
                "{uri}"
            );
            assert_eq!(
                header_str(&headers, dux_core::answer::SUBJECT_HEADER),
                Some("startup-log"),
                "{uri}"
            );
            assert_eq!(body["error"], "unknown", "{uri}");
            assert!(
                body["segments"]
                    .as_array()
                    .is_some_and(|segs| segs.iter().any(|s| s["name"] == "nope.log")),
                "{uri}: {body}"
            );
        }

        let (status, headers, body) =
            get_answer(app.clone(), "/api/v1/projects/p1/startup-logs/content").await;
        assert_eq!(status, StatusCode::NOT_FOUND, "{body}");
        assert_eq!(
            header_str(&headers, dux_core::answer::REASON_HEADER),
            Some("unknown")
        );
        assert_eq!(
            header_str(&headers, dux_core::answer::SUBJECT_HEADER),
            Some("startup-log")
        );

        let dir = dux_core::startup::agent_log_dir(&paths, "p1", "s1");
        std::fs::create_dir_all(dir.join("20260101T000000Z-feat.log")).unwrap();
        for uri in [
            "/api/v1/sessions/s1/startup-logs",
            "/api/v1/projects/p1/startup-logs",
            "/api/v1/sessions/s1/startup-logs/content",
            "/api/v1/projects/p1/startup-logs/content",
        ] {
            let (status, headers, body) = get_answer(app.clone(), uri).await;
            assert_eq!(status, StatusCode::INTERNAL_SERVER_ERROR, "{uri}: {body}");
            assert_eq!(
                header_str(&headers, dux_core::answer::REASON_HEADER),
                Some("failed"),
                "{uri}"
            );
            assert_eq!(body["error"], "failed", "{uri}");
            let message = body["message"].as_str().unwrap();
            assert!(message.ends_with('.'), "{uri}: {message}");
            assert!(
                !message.contains(&tmp.path().to_string_lossy().into_owned()),
                "{uri}: {message}"
            );
        }
    }

    #[tokio::test]
    async fn project_list_404_for_unknown_project() {
        let (_tmp, app) = router_no_auth();
        let resp = app
            .oneshot(
                Request::builder()
                    .uri("/api/v1/projects/ghost/startup-logs")
                    .body(axum::body::Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(resp.status(), StatusCode::NOT_FOUND);
        // Assert what is missing too: an unregistered path also 404s through the
        // SPA fallback, so the status alone would pass without the route existing.
        assert_eq!(resp.headers()[dux_core::answer::SUBJECT_HEADER], "project");
    }

    #[tokio::test]
    async fn project_content_404_for_unknown_project() {
        let (_tmp, app) = router_no_auth();
        let resp = app
            .oneshot(
                Request::builder()
                    .uri("/api/v1/projects/ghost/startup-logs/content?name=x.log")
                    .body(axum::body::Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(resp.status(), StatusCode::NOT_FOUND);
        assert_eq!(resp.headers()[dux_core::answer::SUBJECT_HEADER], "project");
    }

    #[tokio::test]
    async fn list_404_for_unknown_session() {
        let (_tmp, app) = router_no_auth();
        let resp = app
            .oneshot(
                Request::builder()
                    .uri("/api/v1/sessions/ghost/startup-logs")
                    .body(axum::body::Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(resp.status(), StatusCode::NOT_FOUND);
    }

    #[tokio::test]
    async fn content_404_for_unknown_session() {
        let (_tmp, app) = router_no_auth();
        let resp = app
            .oneshot(
                Request::builder()
                    .uri("/api/v1/sessions/ghost/startup-logs/content?name=x.log")
                    .body(axum::body::Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(resp.status(), StatusCode::NOT_FOUND);
        // Drain the body so the response is fully consumed.
        let _ = to_bytes(resp.into_body(), usize::MAX).await.unwrap();
    }

    /// A standalone agent runs in a folder of the user's, so it has no project and
    /// no startup-command logs. Asking for them answers an empty list (and for one
    /// file, that the log is not there), never that the agent is not there.
    #[tokio::test]
    async fn a_standalone_agents_logs_are_empty_without_calling_the_agent_missing() {
        let tmp = dux_core::test_scratch::ScratchDir::new();
        let mut engine = crate::test_support::unstarted_test_engine(tmp.path());
        let mut standalone = crate::test_support::sample_agent("standalone");
        standalone.workspace = dux_core::model::AgentWorkspace::Folder(
            dux_core::model::FolderWorkspace::chosen(tmp.path().to_string_lossy().into_owned()),
        );
        engine.sessions.push(standalone);
        let (handle, _join) = crate::test_support::spawn_test_engine(engine);
        let app = crate::server::router(handle);

        let (status, _headers, body) =
            get_answer(app.clone(), "/api/v1/sessions/standalone/startup-logs").await;
        assert_eq!(status, StatusCode::OK, "{body}");
        assert_eq!(body["entries"], serde_json::json!([]));
        assert_eq!(body["selected"], serde_json::Value::Null);

        let (status, headers, body) = get_answer(
            app.clone(),
            "/api/v1/sessions/standalone/startup-logs/content?name=run.log",
        )
        .await;
        assert_eq!(status, StatusCode::NOT_FOUND, "{body}");
        assert_eq!(
            header_str(&headers, dux_core::answer::REASON_HEADER),
            Some("unknown")
        );
        assert_eq!(
            header_str(&headers, dux_core::answer::SUBJECT_HEADER),
            Some("startup-log"),
            "the answer is about the log, not about the agent"
        );

        // An id that matches no agent still answers as it did.
        let (status, headers, _body) =
            get_answer(app.clone(), "/api/v1/sessions/ghost/startup-logs").await;
        assert_eq!(status, StatusCode::NOT_FOUND);
        assert_eq!(
            header_str(&headers, dux_core::answer::SUBJECT_HEADER),
            Some("session")
        );
    }

    /// A read failure must not hand the client the absolute path it failed on.
    /// The failing read is forced with a DIRECTORY named `*.log`: the listing
    /// selects it by extension and `read_log` then fails with `EISDIR`, which is
    /// a path-annotated `anyhow` context in `dux_core::startup`.
    #[test]
    fn a_failed_read_reports_the_cause_without_the_server_path() {
        let tmp = dux_core::test_scratch::ScratchDir::new();
        let paths = test_paths(tmp.path());
        let dir = dux_core::startup::agent_log_dir(&paths, "p1", "s1");
        std::fs::create_dir_all(dir.join("20260101T000000Z-feat.log")).unwrap();

        let Err(err) = collect_logs(&paths, agent_scope("s1")) else {
            panic!("reading a directory as a log file must fail");
        };
        let root = tmp.path().to_string_lossy().into_owned();
        assert!(
            !err.contains(&root),
            "the message must not carry the dux root: {err}"
        );
        assert!(
            !err.contains("20260101T000000Z-feat.log"),
            "nor the full path it failed on: {err}"
        );
        assert!(
            err.starts_with("Could not read the startup command log: "),
            "but it must still say what dux was doing: {err}"
        );
        assert!(
            err.len() > "Could not read the startup command log: ".len(),
            "and keep the OS error as the cause: {err}"
        );
    }
}
