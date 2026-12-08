//! Contract tests keeping every route on the shared answer scheme:
//! - walks every route discovered directly from the router (never a hand-kept list)
//!   with unknown ids and with the engine stopped;
//! - scans non-test server sources to keep non-2xx `StatusCode::` construction
//!   inside `answer.rs` and `auth/`.

use std::collections::BTreeSet;
use std::path::{Path, PathBuf};

use axum::Router;
use axum::body::Body;
use axum::http::{HeaderMap, HeaderValue, Method, Request, StatusCode, header};
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post};
use dux_core::answer::{REASON_HEADER, Reason, SUBJECT_HEADER, Subject};
use dux_core::client::stated::{ACCEPTED_HEADER, ACCEPTED_WITHOUT_RECORD, OPERATION_HEADER};
use dux_core::config::ProjectConfig;
use dux_core::storage::SessionStore;
use tower::ServiceExt;

use crate::auth::Arrival;
use crate::server::{AppState, RouterParams, build_app_and_routes, build_app_and_routes_unchecked};
use crate::test_support::{bootstrap_test_engine, sample_agent, spawn_test_engine, test_paths};

/// Extract every registered path template from axum's `Router` debug output.
fn discover_paths(raw_routes: &Router) -> BTreeSet<String> {
    let debug = format!("{raw_routes:?}");
    let marker = "Node { paths: {";
    let start = debug
        .find(marker)
        .expect("axum Router debug output includes Node { paths: {")
        + marker.len();
    let rest = &debug[start..];

    let mut paths = BTreeSet::new();
    let bytes = rest.as_bytes();
    let mut i = 0;
    while i < bytes.len() {
        match bytes[i] {
            b'}' => break,
            b'"' => {
                i += 1;
                let str_start = i;
                while i < bytes.len() && bytes[i] != b'"' {
                    if bytes[i] == b'\\' && i + 1 < bytes.len() {
                        i += 2;
                    } else {
                        i += 1;
                    }
                }
                let path = &rest[str_start..i];
                if path.starts_with('/') {
                    paths.insert(path.to_string());
                }
                i += 1;
            }
            _ => i += 1,
        }
    }
    paths
}

/// Replace every `{param}` segment in `template` using `value_for`.
fn fill_params(template: &str, mut value_for: impl FnMut(&str) -> &'static str) -> String {
    let mut out = String::with_capacity(template.len() + 16);
    let mut rest = template;
    while let Some(open) = rest.find('{') {
        out.push_str(&rest[..open]);
        rest = &rest[open + 1..];
        let close = rest.find('}').expect("route placeholder closes");
        let name = &rest[..close];
        out.push_str(value_for(name));
        rest = &rest[close + 1..];
    }
    out.push_str(rest);
    out
}

/// Discover every `(Method, path_template)` registered on `raw_routes` without
/// maintaining a hand-kept route list.
async fn discover_routes(raw_routes: &Router) -> Vec<(Method, String)> {
    let paths = discover_paths(raw_routes);
    assert!(
        paths.len() >= 80,
        "expected every route on the router to be discovered, found only {}",
        paths.len()
    );
    let mut discovered = Vec::new();
    for template in paths {
        let uri = fill_params(&template, |_| "probe");
        let resp = raw_routes
            .clone()
            .oneshot(
                Request::builder()
                    .method(Method::OPTIONS)
                    .uri(&uri)
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(
            resp.status(),
            StatusCode::METHOD_NOT_ALLOWED,
            "OPTIONS {template} on the bare router should report its Allow header"
        );
        let allow = resp
            .headers()
            .get(header::ALLOW)
            .and_then(|v| v.to_str().ok())
            .unwrap_or_else(|| panic!("no Allow header for {template}"));
        let mut count = 0;
        for token in allow.split(',').map(str::trim).filter(|t| !t.is_empty()) {
            // Axum adds HEAD automatically to every GET route.
            if token == "HEAD" {
                continue;
            }
            let method: Method = token
                .parse()
                .unwrap_or_else(|e| panic!("invalid Allow method {token:?} for {template}: {e}"));
            discovered.push((method, template.clone()));
            count += 1;
        }
        assert!(count > 0, "no HTTP methods discovered for {template}");
    }
    assert!(
        discovered.len() >= 100,
        "expected >= 100 (method, path) entries, found {}",
        discovered.len()
    );
    discovered
}

/// Verify a single HTTP response against the answer scheme.
async fn check_response(label: &str, response: Response) -> Result<(), String> {
    let status = response.status();
    if status == StatusCode::SWITCHING_PROTOCOLS || status == StatusCode::NOT_MODIFIED {
        return Ok(());
    }
    if status == StatusCode::ACCEPTED {
        if let Some(reason) = response.headers().get(REASON_HEADER) {
            return Err(format!(
                "{label}: 202 must not carry {REASON_HEADER}: {reason:?}"
            ));
        }
        let without_record = response
            .headers()
            .get(ACCEPTED_HEADER)
            .and_then(|v| v.to_str().ok())
            == Some(ACCEPTED_WITHOUT_RECORD);
        if without_record {
            return Ok(());
        }
        let op_header = response
            .headers()
            .get(OPERATION_HEADER)
            .and_then(|v| v.to_str().ok())
            .map(str::to_string);
        let bytes = axum::body::to_bytes(response.into_body(), 1024 * 1024)
            .await
            .map_err(|e| format!("{label}: failed reading 202 body: {e}"))?;
        let json: serde_json::Value = serde_json::from_slice(&bytes).map_err(|e| {
            format!(
                "{label}: 202 body is not JSON and lacks {ACCEPTED_HEADER}: {ACCEPTED_WITHOUT_RECORD}: {e}"
            )
        })?;
        let id = json.get("id").and_then(|v| v.as_str());
        let kind = json.get("kind").and_then(|v| v.as_str());
        let state = json.get("state").and_then(|v| v.as_str());
        if id.is_none() || kind.is_none() || state.is_none() {
            return Err(format!(
                "{label}: 202 body is not an operation record and lacks {ACCEPTED_HEADER}: {json}"
            ));
        }
        if op_header.as_deref() != id {
            return Err(format!(
                "{label}: 202 {OPERATION_HEADER} ({op_header:?}) disagrees with record id ({id:?})"
            ));
        }
        return Ok(());
    }
    if status.is_success() {
        return Ok(());
    }
    let Some(raw_reason) = response.headers().get(REASON_HEADER) else {
        let bytes = axum::body::to_bytes(response.into_body(), 64 * 1024)
            .await
            .unwrap_or_default();
        return Err(format!(
            "{label}: {status} lacks {REASON_HEADER} (body={:?})",
            String::from_utf8_lossy(&bytes)
        ));
    };
    let token = raw_reason
        .to_str()
        .map_err(|e| format!("{label}: {status} has non-ASCII {REASON_HEADER}: {e}"))?;
    let Some(reason) = Reason::parse(token) else {
        return Err(format!(
            "{label}: {status} carries unknown {REASON_HEADER}: {token:?}"
        ));
    };
    if reason.status() != status.as_u16() {
        return Err(format!(
            "{label}: status {status} disagrees with {REASON_HEADER} {token:?} (expects {})",
            reason.status()
        ));
    }
    if matches!(reason, Reason::Unknown | Reason::Changed) {
        let subject = response
            .headers()
            .get(SUBJECT_HEADER)
            .and_then(|v| v.to_str().ok());
        if subject.and_then(Subject::parse).is_none() {
            return Err(format!(
                "{label}: {status} {token} lacks a valid {SUBJECT_HEADER} (got {subject:?})"
            ));
        }
    }
    Ok(())
}

#[derive(Clone, Copy)]
enum RequestShape {
    UnknownId,
    ValidForStopped,
}

#[derive(Clone, Copy)]
enum Transport {
    Http,
    ControlSocket,
}

/// Build a request for `(method, template)` aimed at hitting either an unknown
/// id or (with the engine stopped) a syntactically valid request that reaches
/// the engine.
fn request_for(method: &Method, template: &str, shape: RequestShape) -> Request<Body> {
    let uri = match shape {
        RequestShape::UnknownId => {
            let path = fill_params(template, |_| "no-such-id-0000");
            match template {
                "/api/v1/sessions/{id}/files/raw"
                | "/api/v1/terminals/{tid}/files/raw"
                | "/api/v1/projects/{pid}/terminals/{tid}/files/raw" => {
                    format!("{path}?path=missing.txt")
                }
                "/api/v1/file-drop" => format!("{path}?pty=no-such-id-0000&filename=test.txt"),
                "/api/v1/projects/{id}/worktrees" if method == Method::DELETE => {
                    format!("{path}?path=/tmp/no-such-worktree")
                }
                _ => path,
            }
        }
        RequestShape::ValidForStopped => {
            let path = fill_params(template, |param| match param {
                "id" if template.starts_with("/api/v1/projects/") => "p1",
                "id" if template.starts_with("/api/v1/operations/") => "op-1",
                "id" => "s1",
                "pid" => "p1",
                "tab" => "s1-slot",
                "tid" => "t1",
                "row" => "trow-1",
                "name" => "m1",
                _ => "valid-id",
            });
            match template {
                "/api/v1/sessions/{id}/files/raw"
                | "/api/v1/terminals/{tid}/files/raw"
                | "/api/v1/projects/{pid}/terminals/{tid}/files/raw" => {
                    format!("{path}?path=README.md")
                }
                "/api/v1/file-drop" => format!("{path}?pty=s1&filename=test.txt"),
                "/api/v1/projects/{id}/worktrees" if method == Method::DELETE => {
                    format!("{path}?path=/tmp/wt-1")
                }
                "/api/v1/projects/inspect" => format!("{path}?path=/tmp"),
                "/api/v1/sessions/{id}/changes/children" => format!("{path}?side=unstaged&dir=src"),
                _ => path,
            }
        }
    };

    let mut builder = Request::builder().method(method.clone()).uri(uri);
    let body = if matches!(*method, Method::POST | Method::PUT | Method::PATCH) {
        if template == "/api/v1/file-drop" {
            Body::from("hello")
        } else {
            builder = builder.header(header::CONTENT_TYPE, "application/json");
            let payload = match shape {
                RequestShape::ValidForStopped => valid_json_body(method, template),
                RequestShape::UnknownId => "{}",
            };
            Body::from(payload)
        }
    } else {
        Body::empty()
    };
    builder.body(body).unwrap()
}

/// Minimal syntactically valid JSON bodies so the stopped-engine walk passes
/// request extraction and reaches the engine on every body-taking route.
fn valid_json_body(method: &Method, template: &str) -> &'static str {
    match (method.as_str(), template) {
        ("POST", "/api/v1/projects") => r#"{"path":"/tmp/p1"}"#,
        ("POST", "/api/v1/projects/reorder") => {
            r#"{"project_ids":["p1"],"expected_project_ids":["p1"]}"#
        }
        ("PUT", "/api/v1/projects/{id}/env/{name}" | "/api/v1/global-env/{name}") => {
            r#"{"value":"1"}"#
        }
        ("POST", "/api/v1/projects/{id}/base-branch") => r#"{"branch":"main"}"#,
        ("POST", "/api/v1/projects/{id}/leftover-folders/delete") => {
            r#"{"path":"/tmp/wt-1","delete_branches":[]}"#
        }
        ("POST", "/api/v1/sessions") => {
            r#"{"kind":"new","project_id":"p1","provider":"claude","name":"feat"}"#
        }
        ("POST", "/api/v1/sessions/reorder-global") => {
            r#"{"session_ids":["s1"],"expected_session_ids":["s1"]}"#
        }
        ("POST", "/api/v1/sidebar/order") => r#"{"rows":["s1"],"expected_rows":["s1"]}"#,
        ("POST", "/api/v1/sessions/{id}/pull-requests" | "/api/v1/pull-requests/resolve") => {
            r#"{"reference":"owner/repo#1"}"#
        }
        (
            "POST",
            "/api/v1/sessions/{id}/pull-requests/detach"
            | "/api/v1/sessions/{id}/pull-requests/hide"
            | "/api/v1/sessions/{id}/pull-requests/show",
        ) => r#"{"url":"https://github.com/owner/repo/pull/1"}"#,
        ("POST", "/api/v1/sessions/{id}/pull-requests/move") => {
            r#"{"url":"https://github.com/owner/repo/pull/1","direction":"up"}"#
        }
        ("POST", "/api/v1/sessions/{id}/pull-requests/order") => {
            r#"{"urls":["https://github.com/owner/repo/pull/1"]}"#
        }
        ("POST", "/api/v1/sessions/{id}/pull-requests/sort") => r#"{"sort":"manual"}"#,
        ("POST", "/api/v1/pull-requests/clone-destination") => {
            r#"{"path":"/tmp/dst","host":"github.com","owner_repo":"owner/repo"}"#
        }
        ("POST", "/api/v1/sessions/{id}/tabs/reorder") => {
            r#"{"tab_ids":["s1-slot"],"expected_tab_ids":["s1-slot"]}"#
        }
        ("PUT", "/api/v1/sessions/{id}/focused-tab") => r#"{"tab_id":"s1-slot"}"#,
        ("POST", "/api/v1/terminals/reorder" | "/api/v1/terminal-rows/{row}/reorder") => {
            r#"{"terminal_ids":["t1"],"expected_terminal_ids":["t1"]}"#
        }
        ("POST", "/api/v1/terminals/place") => r#"{"terminal_id":"t1","position":0}"#,
        (
            "POST",
            "/api/v1/sessions/{id}/git/stage"
            | "/api/v1/sessions/{id}/git/unstage"
            | "/api/v1/sessions/{id}/git/discard"
            | "/api/v1/sessions/{id}/changes/delete-file",
        ) => r#"{"path":"README.md"}"#,
        (
            "POST",
            "/api/v1/sessions/{id}/git/stage-files" | "/api/v1/sessions/{id}/git/unstage-files",
        ) => r#"{"paths":["README.md"]}"#,
        ("POST", "/api/v1/sessions/{id}/git/commit") => r#"{"message":"Commit message"}"#,
        ("POST", p)
            if p.ends_with("/files/read")
                || p.ends_with("/files/diff")
                || p.ends_with("/files/info")
                || p.ends_with("/files/create-file")
                || p.ends_with("/files/create-dir")
                || p.ends_with("/files/delete")
                || p.ends_with("/files/open-in-editor") =>
        {
            r#"{"path":"README.md"}"#
        }
        ("POST", p) if p.ends_with("/files/write") => r#"{"path":"README.md","content":"hello"}"#,
        ("POST", p) if p.ends_with("/files/rename") => r#"{"from":"a.txt","to":"b.txt"}"#,
        ("POST", "/api/v1/browse/mkdir") => r#"{"parent":"/tmp","name":"sub"}"#,
        ("PUT", "/api/v1/macros") => r#"{"version":"v1","macros":[]}"#,
        ("PUT", "/api/v1/macros/{name}") => r#"{"text":"hi","surface":"both"}"#,
        ("PUT", "/api/v1/global-env") => r#"{"version":"v1","env":{}}"#,
        ("PUT", "/api/v1/providers") => {
            r#"{"version":"v1","default_provider":"claude","providers":[]}"#
        }
        ("PUT", "/api/v1/ui/changes-pane") => r#"{"open":true}"#,
        ("POST", "/api/v1/ui/agent-sort") => r#"{"sort":"name"}"#,
        ("POST", "/api/v1/config/instance-identity") => r#"{"label":"box"}"#,
        ("POST", "/api/v1/server/tailscale-mode") => r#"{"mode":"no"}"#,
        ("PUT", "/api/v1/config/raw") => r#"{"content":"","token":"t"}"#,
        ("POST", "/api/v1/auth/login" | "/api/v1/auth/cli-login") => r#"{"password":"secret"}"#,
        ("POST", "/api/v1/auth/password") => r#"{"password":"a-strong-password-here-123"}"#,
        _ => "{}",
    }
}

async fn walk_routes(
    app: &Router,
    routes: &[(Method, String)],
    shape: RequestShape,
    transport: Transport,
) -> Vec<String> {
    let mut violations = Vec::new();
    for (method, template) in routes {
        let mut req = request_for(method, template, shape);
        if matches!(transport, Transport::ControlSocket) {
            req.extensions_mut()
                .insert(axum::extract::ConnectInfo(Arrival::Unix { uid: 1000 }));
        }
        let mode = match (shape, transport) {
            (RequestShape::UnknownId, Transport::Http) => "unknown-id",
            (RequestShape::UnknownId, Transport::ControlSocket) => "unknown-id/control-socket",
            (RequestShape::ValidForStopped, Transport::Http) => "stopped-engine",
            (RequestShape::ValidForStopped, Transport::ControlSocket) => {
                "stopped-engine/control-socket"
            }
        };
        let label = format!("{mode} {method} {template}");
        let resp = app.clone().oneshot(req).await.unwrap();
        if let Err(err) = check_response(&label, resp).await {
            violations.push(err);
        }
    }
    violations
}

fn seeded_engine_for_walk(root: &Path) -> dux_core::engine::Engine {
    let paths = test_paths(root);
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
        store.create_session(&sample_agent("s1")).unwrap();
    }
    bootstrap_test_engine(&paths).unwrap()
}

fn test_params() -> RouterParams {
    RouterParams::plain_http().with_release_notes_api_base("http://127.0.0.1:1")
}

#[tokio::test]
async fn every_route_answers_within_the_scheme_for_unknown_ids_and_a_stopped_engine() {
    // Pass 1: live engine, unknown ids on every route over HTTP and the control socket.
    let tmp = dux_core::test_scratch::ScratchDir::new();
    let engine = seeded_engine_for_walk(tmp.path());
    let (handle, _join) = spawn_test_engine(engine);
    let (app, raw_routes) = build_app_and_routes(handle, Router::<AppState>::new(), test_params());
    let routes = discover_routes(&raw_routes).await;

    let mut violations = walk_routes(&app, &routes, RequestShape::UnknownId, Transport::Http).await;
    violations.extend(
        walk_routes(
            &app,
            &routes,
            RequestShape::UnknownId,
            Transport::ControlSocket,
        )
        .await,
    );

    // Static assets miss, unmatched /api/ path, and wrong-method requests.
    for (label, method, uri) in [
        ("missing asset", Method::GET, "/assets/no-such-bundle.js"),
        ("unknown api route", Method::GET, "/api/v1/no-such-route"),
        ("wrong method on api", Method::DELETE, "/api/v1/workspace"),
        ("wrong method on healthz", Method::POST, "/healthz"),
    ] {
        let resp = app
            .clone()
            .oneshot(
                Request::builder()
                    .method(method)
                    .uri(uri)
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        if let Err(err) = check_response(label, resp).await {
            violations.push(err);
        }
    }

    // Pass 2: stopped engine, valid requests on every route over HTTP and the control socket.
    let tmp_stopped = dux_core::test_scratch::ScratchDir::new();
    let stopped_engine = seeded_engine_for_walk(tmp_stopped.path());
    let (stopped_handle, join) = spawn_test_engine(stopped_engine);
    let (stopped_app, stopped_raw) = build_app_and_routes(
        stopped_handle.clone(),
        Router::<AppState>::new(),
        test_params(),
    );
    let stopped_routes = discover_routes(&stopped_raw).await;
    stopped_handle.shutdown().await;
    let _ = join.join();

    violations.extend(
        walk_routes(
            &stopped_app,
            &stopped_routes,
            RequestShape::ValidForStopped,
            Transport::Http,
        )
        .await,
    );
    violations.extend(
        walk_routes(
            &stopped_app,
            &stopped_routes,
            RequestShape::ValidForStopped,
            Transport::ControlSocket,
        )
        .await,
    );

    assert!(
        violations.is_empty(),
        "route contract violations ({}):\n{}",
        violations.len(),
        violations.join("\n")
    );
}

#[tokio::test]
async fn a_route_added_without_the_scheme_fails_the_walk() {
    let tmp = dux_core::test_scratch::ScratchDir::new();
    let engine = seeded_engine_for_walk(tmp.path());
    let (handle, _join) = spawn_test_engine(engine);

    let extra = Router::<AppState>::new()
        .route(
            "/api/v1/probe-missing-reason/{id}",
            get(|| async { (StatusCode::BAD_REQUEST, "bare refusal").into_response() }),
        )
        .route(
            "/api/v1/probe-wrong-status/{id}",
            post(|| async {
                let mut headers = HeaderMap::new();
                headers.insert(REASON_HEADER, HeaderValue::from_static("refused"));
                (StatusCode::BAD_REQUEST, headers, "mismatch").into_response()
            }),
        );

    let (app, raw_routes) = build_app_and_routes_unchecked(handle, extra, test_params());
    let routes = discover_routes(&raw_routes).await;
    assert!(
        routes
            .iter()
            .any(|(m, p)| *m == Method::GET && p == "/api/v1/probe-missing-reason/{id}"),
        "newly added GET route must be discovered automatically"
    );
    assert!(
        routes
            .iter()
            .any(|(m, p)| *m == Method::POST && p == "/api/v1/probe-wrong-status/{id}"),
        "newly added POST route must be discovered automatically"
    );

    let probe_only: Vec<(Method, String)> = routes
        .into_iter()
        .filter(|(_, p)| p.starts_with("/api/v1/probe-"))
        .collect();
    let violations = walk_routes(&app, &probe_only, RequestShape::UnknownId, Transport::Http).await;
    assert_eq!(violations.len(), 2, "{violations:?}");
    assert!(
        violations
            .iter()
            .any(|v| v.contains("/api/v1/probe-missing-reason/{id}") && v.contains("lacks")),
        "{violations:?}"
    );
    assert!(
        violations
            .iter()
            .any(|v| v.contains("/api/v1/probe-wrong-status/{id}") && v.contains("disagrees")),
        "{violations:?}"
    );
}

// ── Source scan keeping non-2xx StatusCode:: inside answer.rs and auth/ ──────

const ALLOWED_STATUS_CONSTS: &[&str] = &[
    "OK",
    "CREATED",
    "ACCEPTED",
    "NO_CONTENT",
    "SWITCHING_PROTOCOLS",
    "NOT_MODIFIED",
];

fn mask_block_comment(bytes: &[u8], i: &mut usize, out: &mut String) {
    out.push_str("  ");
    *i += 2;
    let mut depth = 1usize;
    while *i < bytes.len() && depth > 0 {
        if bytes[*i] == b'/' && *i + 1 < bytes.len() && bytes[*i + 1] == b'*' {
            depth += 1;
            out.push_str("  ");
            *i += 2;
        } else if bytes[*i] == b'*' && *i + 1 < bytes.len() && bytes[*i + 1] == b'/' {
            depth -= 1;
            out.push_str("  ");
            *i += 2;
        } else {
            out.push(if bytes[*i] == b'\n' { '\n' } else { ' ' });
            *i += 1;
        }
    }
}

fn try_mask_raw_string(bytes: &[u8], i: &mut usize, out: &mut String) -> bool {
    let raw_start = if bytes[*i] == b'r' {
        Some(*i)
    } else if bytes[*i] == b'b' && *i + 1 < bytes.len() && bytes[*i + 1] == b'r' {
        Some(*i + 1)
    } else {
        None
    };
    let Some(r_pos) = raw_start else {
        return false;
    };
    let prev_ident = *i > 0 && (bytes[*i - 1].is_ascii_alphanumeric() || bytes[*i - 1] == b'_');
    if prev_ident {
        return false;
    }
    let mut j = r_pos + 1;
    while j < bytes.len() && bytes[j] == b'#' {
        j += 1;
    }
    if j >= bytes.len() || bytes[j] != b'"' {
        return false;
    }
    let hashes = j - (r_pos + 1);
    while *i <= j {
        out.push(' ');
        *i += 1;
    }
    while *i < bytes.len() {
        if bytes[*i] == b'"'
            && *i + hashes < bytes.len()
            && bytes[*i + 1..=*i + hashes].iter().all(|&b| b == b'#')
        {
            for _ in 0..=hashes {
                out.push(' ');
                *i += 1;
            }
            break;
        }
        out.push(if bytes[*i] == b'\n' { '\n' } else { ' ' });
        *i += 1;
    }
    true
}

/// Replace comments, string literals (including multi-line raw strings) and
/// char literals with spaces while preserving newlines, so line numbers and
/// brace nesting remain exact.
fn mask_non_code(source: &str) -> String {
    let bytes = source.as_bytes();
    let mut out = String::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'/' && i + 1 < bytes.len() && bytes[i + 1] == b'/' {
            while i < bytes.len() && bytes[i] != b'\n' {
                out.push(' ');
                i += 1;
            }
            continue;
        }
        if bytes[i] == b'/' && i + 1 < bytes.len() && bytes[i + 1] == b'*' {
            mask_block_comment(bytes, &mut i, &mut out);
            continue;
        }
        if try_mask_raw_string(bytes, &mut i, &mut out) {
            continue;
        }
        if bytes[i] == b'"' {
            out.push(' ');
            i += 1;
            while i < bytes.len() {
                if bytes[i] == b'\\' && i + 1 < bytes.len() {
                    out.push(' ');
                    out.push(if bytes[i + 1] == b'\n' { '\n' } else { ' ' });
                    i += 2;
                    continue;
                }
                let b = bytes[i];
                out.push(if b == b'\n' { '\n' } else { ' ' });
                i += 1;
                if b == b'"' {
                    break;
                }
            }
            continue;
        }
        if bytes[i] == b'\'' {
            if i + 2 < bytes.len() && bytes[i + 1] == b'\\' {
                if let Some(end) = (i + 2..bytes.len().min(i + 10)).find(|&k| bytes[k] == b'\'') {
                    while i <= end {
                        out.push(' ');
                        i += 1;
                    }
                    continue;
                }
            } else if i + 2 < bytes.len() && bytes[i + 2] == b'\'' {
                out.push_str("   ");
                i += 3;
                continue;
            }
        }
        let ch = source[i..].chars().next().unwrap();
        out.push(ch);
        i += ch.len_utf8();
    }
    out
}

/// Find non-2xx `StatusCode::` constructions in non-test lines of `source`.
/// Skips `#[cfg(test)]` blocks (including when production code follows them),
/// allows the success/304 constants, and allows status comparisons (`==`/`!=`).
fn scan_disallowed_status_codes(path: &str, source: &str) -> Vec<String> {
    let masked = mask_non_code(source);
    let mut hits = Vec::new();
    let mut pending_cfg_test = false;
    let mut skip_brace_depth: usize = 0;

    for (idx, (raw_line, code)) in source.lines().zip(masked.lines()).enumerate() {
        let trimmed = code.trim();

        if skip_brace_depth > 0 {
            for ch in code.chars() {
                match ch {
                    '{' => skip_brace_depth += 1,
                    '}' => skip_brace_depth -= 1,
                    _ => {}
                }
            }
            continue;
        }

        if trimmed == "#[cfg(test)]" {
            pending_cfg_test = true;
            continue;
        }

        if pending_cfg_test {
            if trimmed.is_empty() || trimmed.starts_with("#[") {
                continue;
            }
            let opens = code.chars().filter(|&c| c == '{').count();
            let closes = code.chars().filter(|&c| c == '}').count();
            if opens > 0 {
                pending_cfg_test = false;
                skip_brace_depth = opens.saturating_sub(closes);
                continue;
            }
            if trimmed.ends_with(';') {
                pending_cfg_test = false;
                continue;
            }
            continue;
        }

        let needle = "StatusCode::";
        let mut search = code;
        let mut offset = 0;
        while let Some(pos) = search.find(needle) {
            let abs = offset + pos;
            let before = code[..abs].trim_end();
            let after = &code[abs + needle.len()..];
            let ident: String = after
                .chars()
                .take_while(|c| *c == '_' || c.is_ascii_alphanumeric())
                .collect();
            let is_comparison = before.ends_with("==") || before.ends_with("!=");
            if !is_comparison && !ALLOWED_STATUS_CONSTS.contains(&ident.as_str()) {
                hits.push(format!("{path}:{}: {}", idx + 1, raw_line.trim()));
            }
            let step = pos + needle.len();
            search = &search[step..];
            offset += step;
        }
    }
    hits
}

fn collect_rs_files(dir: &Path, out: &mut Vec<PathBuf>) {
    for entry in std::fs::read_dir(dir).expect("read src dir") {
        let path = entry.expect("dir entry").path();
        if path.is_dir() {
            collect_rs_files(&path, out);
        } else if path.extension().is_some_and(|e| e == "rs") {
            out.push(path);
        }
    }
}

#[test]
fn no_non_2xx_status_code_is_constructed_outside_answer_and_auth() {
    let src_dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("src");
    let mut files = Vec::new();
    collect_rs_files(&src_dir, &mut files);
    files.sort();

    let mut hits = Vec::new();
    for file in files {
        let rel = file
            .strip_prefix(&src_dir)
            .unwrap()
            .to_string_lossy()
            .replace('\\', "/");
        if rel == "answer.rs"
            || rel == "auth/middleware.rs"
            || rel == "auth/routes.rs"
            || rel == "test_support.rs"
            || rel.ends_with("_tests.rs")
        {
            continue;
        }
        let source = std::fs::read_to_string(&file).expect("read source");
        hits.extend(scan_disallowed_status_codes(&rel, &source));
    }
    assert!(
        hits.is_empty(),
        "non-2xx StatusCode:: constructed outside answer.rs and auth/:\n{}",
        hits.join("\n")
    );
}

#[test]
fn status_code_scanner_catches_real_constructions_and_skips_tests_and_comparisons() {
    let sample = r"
fn ok_route() -> StatusCode { StatusCode::OK }
fn check(s: StatusCode) -> bool { s == StatusCode::PAYLOAD_TOO_LARGE }
#[cfg(test)]
mod tests {
    fn t() { let _ = StatusCode::BAD_REQUEST; }
}
fn after_tests_leak() -> StatusCode {
    StatusCode::INTERNAL_SERVER_ERROR
}
";
    let hits = scan_disallowed_status_codes("sample.rs", sample);
    assert_eq!(hits.len(), 1, "{hits:?}");
    assert!(
        hits[0].contains("StatusCode::INTERNAL_SERVER_ERROR"),
        "{hits:?}"
    );
}

#[tokio::test]
#[should_panic(expected = "disagrees with x-dux-reason")]
async fn router_contract_layer_panics_on_status_reason_mismatch() {
    let tmp = dux_core::test_scratch::ScratchDir::new();
    let engine = seeded_engine_for_walk(tmp.path());
    let (handle, _join) = spawn_test_engine(engine);
    let extra = Router::<AppState>::new().route(
        "/api/v1/probe-bad-status",
        get(|| async {
            let mut headers = HeaderMap::new();
            headers.insert(REASON_HEADER, HeaderValue::from_static("refused"));
            (StatusCode::BAD_REQUEST, headers, "mismatch").into_response()
        }),
    );
    let app = crate::server::build_app(handle, extra, test_params());
    let _ = app
        .oneshot(
            Request::builder()
                .method(Method::GET)
                .uri("/api/v1/probe-bad-status")
                .body(Body::empty())
                .unwrap(),
        )
        .await;
}

#[tokio::test]
#[should_panic(expected = "202")]
async fn router_contract_layer_panics_on_bare_202() {
    let tmp = dux_core::test_scratch::ScratchDir::new();
    let engine = seeded_engine_for_walk(tmp.path());
    let (handle, _join) = spawn_test_engine(engine);
    let extra = Router::<AppState>::new().route(
        "/api/v1/probe-bare-202",
        post(|| async { (StatusCode::ACCEPTED, "accepted").into_response() }),
    );
    let app = crate::server::build_app(handle, extra, test_params());
    let _ = app
        .oneshot(
            Request::builder()
                .method(Method::POST)
                .uri("/api/v1/probe-bare-202")
                .body(Body::empty())
                .unwrap(),
        )
        .await;
}
