//! Contract tests keeping every route on the shared answer scheme:
//! - walks every route discovered directly from the router (never a hand-kept list)
//!   with unknown ids and with the engine stopped;
//! - scans non-test server sources to keep non-2xx and hand-built 202 status
//!   construction inside `answer.rs` and `auth/`.

use std::collections::{BTreeMap, BTreeSet};
use std::net::SocketAddr;
use std::path::{Path, PathBuf};

use axum::Router;
use axum::body::Body;
use axum::http::{HeaderMap, HeaderName, HeaderValue, Method, Request, StatusCode, header};
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post};
use dux_core::answer::{REASON_HEADER, Reason, SUBJECT_HEADER, Subject};
use dux_core::client::stated::{ACCEPTED_HEADER, ACCEPTED_WITHOUT_RECORD, OPERATION_HEADER};
use dux_core::config::ProjectConfig;
use dux_core::storage::SessionStore;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tower::ServiceExt;

use crate::auth::Arrival;
use crate::server::{AppState, RouterParams, build_app_and_routes};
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

struct CheckedResponse {
    status: StatusCode,
    reason: Option<Reason>,
    body: String,
}

async fn check_accepted_response(
    label: &str,
    response: Response,
) -> Result<CheckedResponse, String> {
    let status = response.status();
    if let Some(reason) = response.headers().get(REASON_HEADER) {
        return Err(format!(
            "{label}: 202 must not carry {REASON_HEADER} ({reason:?}); return it through answer::accepted or answer::accepted_without_record"
        ));
    }
    let without_record = response
        .headers()
        .get(ACCEPTED_HEADER)
        .and_then(|v| v.to_str().ok())
        == Some(ACCEPTED_WITHOUT_RECORD);
    if without_record {
        return Ok(CheckedResponse {
            status,
            reason: None,
            body: String::new(),
        });
    }
    let op_header = response
        .headers()
        .get(OPERATION_HEADER)
        .and_then(|v| v.to_str().ok())
        .map(str::to_string);
    let bytes = axum::body::to_bytes(response.into_body(), 1024 * 1024)
        .await
        .map_err(|e| {
            format!(
                "{label}: failed reading 202 body ({e}); return 202 through answer::accepted or answer::accepted_without_record"
            )
        })?;
    let json: serde_json::Value = serde_json::from_slice(&bytes).map_err(|e| {
        format!(
            "{label}: 202 body is not JSON and lacks {ACCEPTED_HEADER}: {ACCEPTED_WITHOUT_RECORD} ({e}); return an operation record through answer::accepted or use answer::accepted_without_record"
        )
    })?;
    let id = json.get("id").and_then(|v| v.as_str());
    let kind = json.get("kind").and_then(|v| v.as_str());
    let state = json.get("state").and_then(|v| v.as_str());
    if id.is_none() || kind.is_none() || state.is_none() {
        return Err(format!(
            "{label}: 202 body is not an operation record and lacks {ACCEPTED_HEADER}: {ACCEPTED_WITHOUT_RECORD} (body={json}); return an operation record through answer::accepted or use answer::accepted_without_record"
        ));
    }
    if op_header.as_deref() != id {
        return Err(format!(
            "{label}: 202 {OPERATION_HEADER} ({op_header:?}) disagrees with record id ({id:?}); build the response through answer::accepted so the header matches the record"
        ));
    }
    Ok(CheckedResponse {
        status,
        reason: None,
        body: String::from_utf8_lossy(&bytes).into_owned(),
    })
}

/// Verify a single HTTP response against the answer scheme.
async fn check_response(label: &str, response: Response) -> Result<CheckedResponse, String> {
    let status = response.status();
    if status == StatusCode::SWITCHING_PROTOCOLS || status == StatusCode::NOT_MODIFIED {
        return Ok(CheckedResponse {
            status,
            reason: None,
            body: String::new(),
        });
    }
    if status == StatusCode::ACCEPTED {
        return check_accepted_response(label, response).await;
    }
    if status.is_success() {
        return Ok(CheckedResponse {
            status,
            reason: None,
            body: String::new(),
        });
    }
    let Some(raw_reason) = response.headers().get(REASON_HEADER) else {
        let bytes = axum::body::to_bytes(response.into_body(), 64 * 1024)
            .await
            .unwrap_or_default();
        return Err(format!(
            "{label}: {status} lacks {REASON_HEADER} (body={:?}); build the refusal through crates/dux-web/src/answer.rs instead of returning a raw status",
            String::from_utf8_lossy(&bytes)
        ));
    };
    let token = raw_reason.to_str().map_err(|e| {
        format!(
            "{label}: {status} has non-ASCII {REASON_HEADER} ({e}); build the refusal through crates/dux-web/src/answer.rs"
        )
    })?;
    let Some(reason) = Reason::parse(token) else {
        return Err(format!(
            "{label}: {status} carries unknown {REASON_HEADER}: {token:?}; use a Reason variant declared in dux_core::answer::Reason"
        ));
    };
    if reason.status() != status.as_u16() {
        return Err(format!(
            "{label}: status {status} disagrees with {REASON_HEADER} {token:?} (expects {}); build the refusal through crates/dux-web/src/answer.rs so status and reason match",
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
                "{label}: {status} {token} lacks a valid {SUBJECT_HEADER} (got {subject:?}); set a Subject via answer::unknown or answer::changed"
            ));
        }
    }
    let body = if status == StatusCode::BAD_REQUEST || reason == Reason::Invalid {
        let bytes = axum::body::to_bytes(response.into_body(), 64 * 1024)
            .await
            .unwrap_or_default();
        String::from_utf8_lossy(&bytes).into_owned()
    } else {
        String::new()
    };
    Ok(CheckedResponse {
        status,
        reason: Some(reason),
        body,
    })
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

#[derive(Clone, Copy)]
enum BodySpec {
    /// Route reads a JSON body; `unknown_id` is sent in the live unknown-id pass
    /// and `stopped` in the stopped-engine pass.
    Json {
        unknown_id: &'static str,
        stopped: &'static str,
    },
    /// Route reads a JSON body listing the live terminals in the unknown-id pass
    /// and `stopped` in the stopped-engine pass.
    CurrentTerminals { stopped: &'static str },
    /// Route reads a raw non-JSON body.
    Raw(&'static str),
    /// Route takes no body.
    Empty,
}

impl BodySpec {
    const fn json(body: &'static str) -> Self {
        Self::Json {
            unknown_id: body,
            stopped: body,
        }
    }

    const fn json_pair(unknown_id: &'static str, stopped: &'static str) -> Self {
        Self::Json {
            unknown_id,
            stopped,
        }
    }
}

type RouteBody = (&'static str, &'static str, BodySpec);

/// Every `POST`, `PUT`, and `PATCH` route served by the router, paired with a
/// body that passes request validation in both the live unknown-id pass and the
/// stopped-engine pass. Missing, wrong-method, or rejected entries fail the walk.
const ROUTE_BODIES: &[RouteBody] = &[
    // Auth
    (
        "POST",
        "/api/v1/auth/cli-login",
        BodySpec::json(r#"{"password":"secret"}"#),
    ),
    ("POST", "/api/v1/auth/cli-logout", BodySpec::Empty),
    (
        "POST",
        "/api/v1/auth/dismiss-no-auth-warning",
        BodySpec::Empty,
    ),
    (
        "POST",
        "/api/v1/auth/login",
        BodySpec::json(r#"{"password":"secret"}"#),
    ),
    ("POST", "/api/v1/auth/logout", BodySpec::Empty),
    (
        "POST",
        "/api/v1/auth/password",
        BodySpec::json(r#"{"current":"k9#mP2$vL7@xQ4&nR8!wZ3","new":"k9#mP2$vL7@xQ4&nR8!wZ3"}"#),
    ),
    // Browse
    (
        "POST",
        "/api/v1/browse/mkdir",
        BodySpec::json(r#"{"parent":"/tmp/dux-no-such-parent-0000","name":"sub"}"#),
    ),
    // Config, preferences, macros, providers, global env
    (
        "POST",
        "/api/v1/config/instance-identity",
        BodySpec::json(r#"{"title":"box"}"#),
    ),
    (
        "PUT",
        "/api/v1/config/raw",
        BodySpec::json(r#"{"content":"","token":"t"}"#),
    ),
    ("POST", "/api/v1/config/reload", BodySpec::Empty),
    ("PATCH", "/api/v1/config/settings", BodySpec::json("{}")),
    (
        "POST",
        "/api/v1/defaults/toggle-randomized-pet-name",
        BodySpec::Empty,
    ),
    ("POST", "/api/v1/file-drop", BodySpec::Raw("hello")),
    ("POST", "/api/v1/first-load/dismiss", BodySpec::Empty),
    (
        "POST",
        "/api/v1/hints/claim",
        BodySpec::json(r#"{"hint":"link_forward"}"#),
    ),
    ("POST", "/api/v1/hints/reset", BodySpec::Empty),
    ("POST", "/api/v1/github/recheck", BodySpec::Empty),
    (
        "PUT",
        "/api/v1/global-env",
        BodySpec::json(r#"{"version":"v1","env":{}}"#),
    ),
    (
        "PUT",
        "/api/v1/global-env/{name}",
        BodySpec::json(r#"{"value":"1"}"#),
    ),
    (
        "PUT",
        "/api/v1/macros",
        BodySpec::json(r#"{"entries":[],"version":"v1"}"#),
    ),
    (
        "PUT",
        "/api/v1/macros/{name}",
        BodySpec::json(r#"{"text":"hi","surface":"both"}"#),
    ),
    (
        "PUT",
        "/api/v1/providers",
        BodySpec::json(
            r#"{"version":"v1","default_provider":"claude","providers":[{"name":"claude","settings":{"command":"claude"}}]}"#,
        ),
    ),
    (
        "POST",
        "/api/v1/server/tailscale-mode",
        BodySpec::json(r#"{"mode":"no"}"#),
    ),
    (
        "POST",
        "/api/v1/ui/agent-sort",
        BodySpec::json(r#"{"sort":"manual"}"#),
    ),
    (
        "PUT",
        "/api/v1/ui/changes-pane",
        BodySpec::json(r#"{"visible":true}"#),
    ),
    (
        "POST",
        "/api/v1/ui/toggle-always-show-tab-strip",
        BodySpec::Empty,
    ),
    ("POST", "/api/v1/ui/toggle-copy-on-select", BodySpec::Empty),
    (
        "POST",
        "/api/v1/ui/toggle-github-integration",
        BodySpec::Empty,
    ),
    (
        "POST",
        "/api/v1/ui/toggle-hide-finished-pull-requests",
        BodySpec::Empty,
    ),
    (
        "POST",
        "/api/v1/ui/toggle-pr-banner-position",
        BodySpec::Empty,
    ),
    // Projects
    (
        "POST",
        "/api/v1/projects",
        BodySpec::json_pair(
            r#"{"path":"/tmp/dux-no-such-project-0000"}"#,
            r#"{"path":"/tmp/p1"}"#,
        ),
    ),
    (
        "POST",
        "/api/v1/projects/reorder",
        BodySpec::json(r#"{"project_ids":["p1"],"expected_project_ids":["p1"]}"#),
    ),
    (
        "PATCH",
        "/api/v1/projects/{id}",
        BodySpec::json(r#"{"auto_reopen_agents":true}"#),
    ),
    (
        "POST",
        "/api/v1/projects/{id}/base-branch",
        BodySpec::json(r#"{"branch":"main"}"#),
    ),
    (
        "POST",
        "/api/v1/projects/{id}/checkout-default",
        BodySpec::Empty,
    ),
    (
        "PUT",
        "/api/v1/projects/{id}/env/{name}",
        BodySpec::json(r#"{"value":"1"}"#),
    ),
    (
        "POST",
        "/api/v1/projects/{id}/leftover-folders/delete",
        BodySpec::json(r#"{"path":"/tmp/wt-1","delete_branches":[]}"#),
    ),
    (
        "POST",
        "/api/v1/projects/{id}/worktrees/stop-programs",
        BodySpec::json(
            r#"{"asked":{"run":"r","turn":1},"folder":"/tmp/wt-1","delete_branch":false,"programs":[]}"#,
        ),
    ),
    (
        "POST",
        "/api/v1/projects/{id}/worktrees/keep",
        BodySpec::json(r#"{"asked":{"run":"r","turn":1},"folder":"/tmp/wt-1"}"#),
    ),
    ("POST", "/api/v1/projects/{id}/pull", BodySpec::Empty),
    ("POST", "/api/v1/projects/{id}/terminals", BodySpec::Empty),
    // Project terminal files
    (
        "POST",
        "/api/v1/projects/{pid}/terminals/{tid}/files/create-dir",
        BodySpec::json(r#"{"path":"README.md"}"#),
    ),
    (
        "POST",
        "/api/v1/projects/{pid}/terminals/{tid}/files/create-file",
        BodySpec::json(r#"{"path":"README.md"}"#),
    ),
    (
        "POST",
        "/api/v1/projects/{pid}/terminals/{tid}/files/delete",
        BodySpec::json(r#"{"path":"README.md"}"#),
    ),
    (
        "POST",
        "/api/v1/projects/{pid}/terminals/{tid}/files/info",
        BodySpec::json(r#"{"path":"README.md"}"#),
    ),
    (
        "POST",
        "/api/v1/projects/{pid}/terminals/{tid}/files/list",
        BodySpec::Empty,
    ),
    (
        "POST",
        "/api/v1/projects/{pid}/terminals/{tid}/files/open-in-editor",
        BodySpec::json(r#"{"path":"README.md"}"#),
    ),
    (
        "POST",
        "/api/v1/projects/{pid}/terminals/{tid}/files/read",
        BodySpec::json(r#"{"path":"README.md"}"#),
    ),
    (
        "POST",
        "/api/v1/projects/{pid}/terminals/{tid}/files/rename",
        BodySpec::json(r#"{"from":"a.txt","to":"b.txt"}"#),
    ),
    (
        "POST",
        "/api/v1/projects/{pid}/terminals/{tid}/files/tree",
        BodySpec::json(r#"{"dir":""}"#),
    ),
    (
        "POST",
        "/api/v1/projects/{pid}/terminals/{tid}/files/writable",
        BodySpec::Empty,
    ),
    (
        "POST",
        "/api/v1/projects/{pid}/terminals/{tid}/files/write",
        BodySpec::json(r#"{"path":"README.md","content":"hello"}"#),
    ),
    // Pull requests (top-level)
    (
        "POST",
        "/api/v1/pull-requests/clone-destination",
        BodySpec::json(r#"{"path":"/tmp/dst","host":"github.com","owner_repo":"owner/repo"}"#),
    ),
    (
        "POST",
        "/api/v1/pull-requests/resolve",
        BodySpec::json(r#"{"reference":"owner/repo#1"}"#),
    ),
    // Sessions and sidebar
    (
        "POST",
        "/api/v1/sessions",
        BodySpec::json_pair(
            r#"{"kind":"new","project_id":"no-such-id-0000","name":"feat"}"#,
            r#"{"kind":"new","project_id":"p1","name":"feat"}"#,
        ),
    ),
    (
        "POST",
        "/api/v1/sessions/reorder-global",
        BodySpec::json(r#"{"session_ids":["s1"]}"#),
    ),
    (
        "POST",
        "/api/v1/sidebar/order",
        BodySpec::json(
            r#"{"expected_session_ids":["s1"],"expected_terminal_ids":[],"expected_sort":"manual","session_ids":["s1"],"terminal_ids":[],"placements":[],"sort":"manual"}"#,
        ),
    ),
    (
        "PATCH",
        "/api/v1/sessions/{id}",
        BodySpec::json(r#"{"title":"renamed"}"#),
    ),
    (
        "POST",
        "/api/v1/sessions/{id}/changes/discard",
        BodySpec::json(r#"{"path":"README.md"}"#),
    ),
    // Session files
    (
        "POST",
        "/api/v1/sessions/{id}/files/create-dir",
        BodySpec::json(r#"{"path":"README.md"}"#),
    ),
    (
        "POST",
        "/api/v1/sessions/{id}/files/create-file",
        BodySpec::json(r#"{"path":"README.md"}"#),
    ),
    (
        "POST",
        "/api/v1/sessions/{id}/files/delete",
        BodySpec::json(r#"{"path":"README.md"}"#),
    ),
    (
        "POST",
        "/api/v1/sessions/{id}/files/diff",
        BodySpec::json(r#"{"path":"README.md"}"#),
    ),
    (
        "POST",
        "/api/v1/sessions/{id}/files/info",
        BodySpec::json(r#"{"path":"README.md"}"#),
    ),
    ("POST", "/api/v1/sessions/{id}/files/list", BodySpec::Empty),
    (
        "POST",
        "/api/v1/sessions/{id}/files/open-in-editor",
        BodySpec::json(r#"{"path":"README.md"}"#),
    ),
    (
        "POST",
        "/api/v1/sessions/{id}/files/read",
        BodySpec::json(r#"{"path":"README.md"}"#),
    ),
    (
        "POST",
        "/api/v1/sessions/{id}/files/rename",
        BodySpec::json(r#"{"from":"a.txt","to":"b.txt"}"#),
    ),
    (
        "POST",
        "/api/v1/sessions/{id}/files/tree",
        BodySpec::json(r#"{"dir":""}"#),
    ),
    (
        "POST",
        "/api/v1/sessions/{id}/files/writable",
        BodySpec::Empty,
    ),
    (
        "POST",
        "/api/v1/sessions/{id}/files/write",
        BodySpec::json(r#"{"path":"README.md","content":"hello"}"#),
    ),
    // Session git
    (
        "POST",
        "/api/v1/sessions/{id}/git/commit",
        BodySpec::json(r#"{"message":"Commit message"}"#),
    ),
    (
        "POST",
        "/api/v1/sessions/{id}/git/discard",
        BodySpec::json(r#"{"path":"README.md"}"#),
    ),
    ("POST", "/api/v1/sessions/{id}/git/pull", BodySpec::Empty),
    ("POST", "/api/v1/sessions/{id}/git/push", BodySpec::Empty),
    (
        "POST",
        "/api/v1/sessions/{id}/git/refresh-changes",
        BodySpec::Empty,
    ),
    (
        "POST",
        "/api/v1/sessions/{id}/git/stage",
        BodySpec::json(r#"{"path":"README.md"}"#),
    ),
    (
        "POST",
        "/api/v1/sessions/{id}/git/stage-files",
        BodySpec::json(r#"{"paths":["README.md"]}"#),
    ),
    (
        "POST",
        "/api/v1/sessions/{id}/git/unstage",
        BodySpec::json(r#"{"path":"README.md"}"#),
    ),
    (
        "POST",
        "/api/v1/sessions/{id}/git/unstage-files",
        BodySpec::json(r#"{"paths":["README.md"]}"#),
    ),
    // Session lifecycle & pull requests
    (
        "PUT",
        "/api/v1/sessions/{id}/focused-tab",
        BodySpec::json(r#"{"tab_id":"s1-slot"}"#),
    ),
    (
        "POST",
        "/api/v1/sessions/{id}/kill",
        BodySpec::json(r#"{"force":false}"#),
    ),
    (
        "POST",
        "/api/v1/sessions/{id}/pull-requests",
        BodySpec::json(r#"{"pr":"owner/repo#1"}"#),
    ),
    (
        "POST",
        "/api/v1/sessions/{id}/pull-requests/detach",
        BodySpec::json(r#"{"host":"github.com","owner_repo":"owner/repo","number":1}"#),
    ),
    (
        "POST",
        "/api/v1/sessions/{id}/pull-requests/hide",
        BodySpec::json(r#"{"host":"github.com","owner_repo":"owner/repo","number":1}"#),
    ),
    (
        "POST",
        "/api/v1/sessions/{id}/pull-requests/move",
        BodySpec::json(
            r#"{"pr":{"host":"github.com","owner_repo":"owner/repo","number":1},"to":"up"}"#,
        ),
    ),
    (
        "PUT",
        "/api/v1/sessions/{id}/pull-requests/order",
        BodySpec::json(r#"{"order":[{"host":"github.com","owner_repo":"owner/repo","number":1}]}"#),
    ),
    (
        "POST",
        "/api/v1/sessions/{id}/pull-requests/refresh",
        BodySpec::Empty,
    ),
    (
        "POST",
        "/api/v1/sessions/{id}/pull-requests/show",
        BodySpec::json(r#"{"host":"github.com","owner_repo":"owner/repo","number":1}"#),
    ),
    (
        "PUT",
        "/api/v1/sessions/{id}/pull-requests/sort",
        BodySpec::json(r#"{"mode":"manual"}"#),
    ),
    (
        "POST",
        "/api/v1/sessions/{id}/reconnect",
        BodySpec::json(r#"{"force":false}"#),
    ),
    (
        "POST",
        "/api/v1/sessions/{id}/recreate-working-copy",
        BodySpec::json(r#"{"restart_tabs":false}"#),
    ),
    (
        "POST",
        "/api/v1/sessions/{id}/rerun-startup-command",
        BodySpec::Empty,
    ),
    // Tabs
    (
        "POST",
        "/api/v1/sessions/{id}/tabs",
        BodySpec::json(r#"{"provider":"claude"}"#),
    ),
    (
        "POST",
        "/api/v1/sessions/{id}/tabs/reorder",
        BodySpec::json(r#"{"tab_ids":["s1-slot"],"expected_tab_ids":["s1-slot"]}"#),
    ),
    (
        "PATCH",
        "/api/v1/sessions/{id}/tabs/{tab}",
        BodySpec::json(r#"{"provider":"claude"}"#),
    ),
    (
        "POST",
        "/api/v1/sessions/{id}/tabs/{tab}/make-first",
        BodySpec::Empty,
    ),
    (
        "POST",
        "/api/v1/conversation-reports",
        BodySpec::json(
            r#"{"token":"unknown","cli":"codex","event":"used","id":"abc","time_ms":1}"#,
        ),
    ),
    (
        "POST",
        "/api/v1/sessions/{id}/tabs/{tab}/start",
        BodySpec::Empty,
    ),
    (
        "POST",
        "/api/v1/sessions/{id}/tabs/{tab}/stop",
        BodySpec::Empty,
    ),
    (
        "POST",
        "/api/v1/sessions/{id}/tabs/{tab}/new-conversation",
        BodySpec::Empty,
    ),
    // Terminals & terminal rows
    ("POST", "/api/v1/sessions/{id}/terminals", BodySpec::Empty),
    (
        "POST",
        "/api/v1/terminal-rows/{row}/reorder",
        BodySpec::json(r#"{"terminal_ids":["t1"]}"#),
    ),
    (
        "POST",
        "/api/v1/terminal-rows/{row}/terminals",
        BodySpec::Empty,
    ),
    ("POST", "/api/v1/terminals", BodySpec::Empty),
    (
        "POST",
        "/api/v1/terminals/place",
        BodySpec::json(r#"{"terminal_id":"no-such-id-0000","after_agent":null}"#),
    ),
    (
        "POST",
        "/api/v1/terminals/reorder",
        BodySpec::CurrentTerminals {
            stopped: r#"{"terminal_ids":["t1"]}"#,
        },
    ),
    // Standalone terminal files
    (
        "POST",
        "/api/v1/terminals/{tid}/files/create-dir",
        BodySpec::json(r#"{"path":"README.md"}"#),
    ),
    (
        "POST",
        "/api/v1/terminals/{tid}/files/create-file",
        BodySpec::json(r#"{"path":"README.md"}"#),
    ),
    (
        "POST",
        "/api/v1/terminals/{tid}/files/delete",
        BodySpec::json(r#"{"path":"README.md"}"#),
    ),
    (
        "POST",
        "/api/v1/terminals/{tid}/files/info",
        BodySpec::json(r#"{"path":"README.md"}"#),
    ),
    (
        "POST",
        "/api/v1/terminals/{tid}/files/list",
        BodySpec::Empty,
    ),
    (
        "POST",
        "/api/v1/terminals/{tid}/files/open-in-editor",
        BodySpec::json(r#"{"path":"README.md"}"#),
    ),
    (
        "POST",
        "/api/v1/terminals/{tid}/files/read",
        BodySpec::json(r#"{"path":"README.md"}"#),
    ),
    (
        "POST",
        "/api/v1/terminals/{tid}/files/rename",
        BodySpec::json(r#"{"from":"a.txt","to":"b.txt"}"#),
    ),
    (
        "POST",
        "/api/v1/terminals/{tid}/files/tree",
        BodySpec::json(r#"{"dir":""}"#),
    ),
    (
        "POST",
        "/api/v1/terminals/{tid}/files/writable",
        BodySpec::Empty,
    ),
    (
        "POST",
        "/api/v1/terminals/{tid}/files/write",
        BodySpec::json(r#"{"path":"README.md","content":"hello"}"#),
    ),
];

fn request_uri(method: &Method, template: &str, shape: RequestShape) -> String {
    match shape {
        RequestShape::UnknownId => {
            let path = fill_params(template, |param| match param {
                // Valid identifier for both macro names and environment variable names.
                "name" => "NO_SUCH_VAR_0000",
                _ => "no-such-id-0000",
            });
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
                "/api/v1/projects/{id}/worktrees/stop-programs/standing" => {
                    format!("{path}?folder=/tmp/no-such-worktree&run=r&turn=1")
                }
                "/api/v1/projects/inspect" => {
                    format!("{path}?path=/tmp/dux-no-such-project-0000")
                }
                "/api/v1/sessions/{id}/changes/children" => format!("{path}?side=unstaged&dir=src"),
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
                "name" => "M1",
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
                "/api/v1/projects/{id}/worktrees/stop-programs/standing" => {
                    format!("{path}?folder=/tmp/wt-1&run=r&turn=1")
                }
                "/api/v1/projects/inspect" => format!("{path}?path=/tmp"),
                "/api/v1/sessions/{id}/changes/children" => format!("{path}?side=unstaged&dir=src"),
                _ => path,
            }
        }
    }
}

/// Validate that `body_table` covers every `POST`/`PUT`/`PATCH` route in
/// `routes` with no duplicates and no stale or wrong-method entries.
fn build_body_map(
    routes: &[(Method, String)],
    body_table: &[RouteBody],
) -> (BTreeMap<(String, String), BodySpec>, Vec<String>) {
    let mut violations = Vec::new();
    let mut map = BTreeMap::new();
    for &(method, template, spec) in body_table {
        let key = (method.to_string(), template.to_string());
        if map.insert(key, spec).is_some() {
            violations.push(format!(
                "{method} {template}: listed more than once in ROUTE_BODIES; remove the duplicate entry in answer_contract_tests.rs"
            ));
        }
    }
    let served: BTreeSet<(String, String)> = routes
        .iter()
        .map(|(m, p)| (m.as_str().to_string(), p.clone()))
        .collect();
    for (method, template) in routes {
        if matches!(*method, Method::POST | Method::PUT | Method::PATCH) {
            let key = (method.as_str().to_string(), template.clone());
            if !map.contains_key(&key) {
                violations.push(format!(
                    "{method} {template}: missing from ROUTE_BODIES; add a BodySpec entry (BodySpec::json(...), BodySpec::Raw(...), or BodySpec::Empty) in answer_contract_tests.rs"
                ));
            }
        }
    }
    for (method, template) in map.keys() {
        if !served.contains(&(method.clone(), template.clone())) {
            violations.push(format!(
                "{method} {template}: listed in ROUTE_BODIES but not served by the router (wrong method or removed route); fix or remove its entry in answer_contract_tests.rs"
            ));
        }
    }
    (map, violations)
}

async fn current_terminal_ids(app: &Router, transport: Transport) -> Vec<String> {
    let mut req = Request::builder()
        .method(Method::GET)
        .uri("/api/v1/terminals")
        .body(Body::empty())
        .unwrap();
    if matches!(transport, Transport::ControlSocket) {
        req.extensions_mut()
            .insert(axum::extract::ConnectInfo(Arrival::Unix { uid: 1000 }));
    }
    let resp = app.clone().oneshot(req).await.unwrap();
    assert_eq!(
        resp.status(),
        StatusCode::OK,
        "GET /api/v1/terminals must succeed while walking live routes"
    );
    let bytes = axum::body::to_bytes(resp.into_body(), 1024 * 1024)
        .await
        .unwrap();
    let list: serde_json::Value = serde_json::from_slice(&bytes).unwrap();
    list.as_array()
        .expect("GET /api/v1/terminals returns an array")
        .iter()
        .map(|terminal| {
            terminal["id"]
                .as_str()
                .expect("terminal carries an id")
                .to_string()
        })
        .collect()
}

/// Build a request for `(method, template)` aimed at hitting either an unknown
/// id or (with the engine stopped) a syntactically valid request that reaches
/// the engine.
async fn request_for(
    app: &Router,
    method: &Method,
    template: &str,
    shape: RequestShape,
    transport: Transport,
    spec: Option<BodySpec>,
) -> Request<Body> {
    let uri = request_uri(method, template, shape);
    let mut builder = Request::builder().method(method.clone()).uri(uri);
    if template.starts_with("/ws/") {
        builder = builder
            .header(header::CONNECTION, "Upgrade")
            .header(header::UPGRADE, "websocket")
            .header("sec-websocket-version", "13")
            .header("sec-websocket-key", "dGhlIHNhbXBsZSBub25jZQ==");
    }
    let body = match spec {
        Some(BodySpec::Json {
            unknown_id,
            stopped,
        }) => {
            builder = builder.header(header::CONTENT_TYPE, "application/json");
            let payload = match shape {
                RequestShape::UnknownId => unknown_id,
                RequestShape::ValidForStopped => stopped,
            };
            Body::from(payload)
        }
        Some(BodySpec::CurrentTerminals { stopped }) => {
            builder = builder.header(header::CONTENT_TYPE, "application/json");
            match shape {
                RequestShape::UnknownId => {
                    let ids = current_terminal_ids(app, transport).await;
                    Body::from(serde_json::json!({ "terminal_ids": ids }).to_string())
                }
                RequestShape::ValidForStopped => Body::from(stopped),
            }
        }
        Some(BodySpec::Raw(raw)) => Body::from(raw),
        Some(BodySpec::Empty) | None => Body::empty(),
    };
    builder.body(body).unwrap()
}

async fn walk_routes(
    app: &Router,
    routes: &[(Method, String)],
    body_table: &[RouteBody],
    shape: RequestShape,
    transport: Transport,
) -> Vec<String> {
    let (body_map, mut violations) = build_body_map(routes, body_table);
    for (method, template) in routes {
        let needs_body_entry = matches!(*method, Method::POST | Method::PUT | Method::PATCH);
        let key = (method.as_str().to_string(), template.clone());
        let spec = body_map.get(&key).copied();
        if needs_body_entry && spec.is_none() {
            continue;
        }
        let mut req = request_for(app, method, template, shape, transport, spec).await;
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
        match check_response(&label, resp).await {
            Err(err) => violations.push(err),
            Ok(checked)
                if checked.status == StatusCode::BAD_REQUEST
                    || checked.reason == Some(Reason::Invalid) =>
            {
                // `oneshot` has no hyper upgrade state, so WebSocket routes on HTTP stop
                // right after validating all four WebSocket headers.
                let expected_no_upgrade = template.starts_with("/ws/")
                    && matches!(transport, Transport::Http)
                    && checked.body.contains("no upgrade state");
                if !expected_no_upgrade {
                    violations.push(format!(
                        "{label}: answered {} invalid ({:?}) instead of passing request validation; fix its entry in ROUTE_BODIES or request_uri",
                        checked.status, checked.body
                    ));
                }
            }
            Ok(_) => {}
        }
    }
    violations
}

/// Send a real HTTP/1.1 WebSocket upgrade request over loopback TCP and return
/// the parsed HTTP response (stopping after headers on `101 Switching Protocols`).
async fn send_ws_upgrade_over_tcp(addr: SocketAddr, path: &str, origin: Option<&str>) -> Response {
    let mut stream = tokio::net::TcpStream::connect(addr)
        .await
        .expect("connect to loopback walk server");
    let origin_header = origin.map_or_else(String::new, |o| format!("Origin: {o}\r\n"));
    let request = format!(
        "GET {path} HTTP/1.1\r\n\
         Host: {addr}\r\n\
         {origin_header}\
         Upgrade: websocket\r\n\
         Connection: Upgrade\r\n\
         Sec-WebSocket-Version: 13\r\n\
         Sec-WebSocket-Key: dGhlIHNhbXBsZSBub25jZQ==\r\n\
         \r\n"
    );
    stream
        .write_all(request.as_bytes())
        .await
        .expect("write WS upgrade request");

    let mut raw = Vec::new();
    let mut buf = [0u8; 4096];
    let head_end = loop {
        let n = stream.read(&mut buf).await.expect("read WS response head");
        assert!(n > 0, "unexpected EOF before response headers on {path}");
        raw.extend_from_slice(&buf[..n]);
        if let Some(pos) = raw.windows(4).position(|w| w == b"\r\n\r\n") {
            break pos;
        }
    };

    let head = String::from_utf8_lossy(&raw[..head_end]).into_owned();
    let mut lines = head.lines();
    let status_line = lines.next().expect("HTTP status line");
    let status_u16: u16 = status_line
        .split_whitespace()
        .nth(1)
        .expect("HTTP status code")
        .parse()
        .expect("numeric HTTP status");
    let status = StatusCode::from_u16(status_u16).expect("valid HTTP status");

    let mut content_length: Option<usize> = None;
    let mut builder = Response::builder().status(status);
    for line in lines {
        if let Some((k, v)) = line.split_once(':') {
            let name = k.trim();
            let val = v.trim();
            if name.eq_ignore_ascii_case("content-length") {
                content_length = val.parse().ok();
            }
            if let (Ok(hn), Ok(hv)) = (
                HeaderName::from_bytes(name.as_bytes()),
                HeaderValue::from_str(val),
            ) {
                builder = builder.header(hn, hv);
            }
        }
    }

    let mut body_bytes = raw[head_end + 4..].to_vec();
    if status != StatusCode::SWITCHING_PROTOCOLS
        && let Some(expected_len) = content_length
    {
        while body_bytes.len() < expected_len {
            let n = stream.read(&mut buf).await.expect("read WS refusal body");
            if n == 0 {
                break;
            }
            body_bytes.extend_from_slice(&buf[..n]);
        }
        body_bytes.truncate(expected_len);
    }
    builder
        .body(Body::from(body_bytes))
        .expect("build parsed WS response")
}

/// Walk every discovered `/ws/*` route over a real loopback TCP server so the
/// request passes `WebSocketUpgrade` and enters each upgrade handler.
async fn walk_ws_routes_over_tcp(
    app: Router,
    routes: &[(Method, String)],
    shape: RequestShape,
) -> Vec<String> {
    let ws_routes: Vec<&(Method, String)> = routes
        .iter()
        .filter(|(_, p)| p.starts_with("/ws/"))
        .collect();
    if ws_routes.is_empty() {
        return Vec::new();
    }
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
        .await
        .expect("bind loopback listener for WS walk");
    let addr = listener.local_addr().expect("local addr");
    let serve_task = tokio::spawn(async move {
        let _ = axum::serve(
            listener,
            app.into_make_service_with_connect_info::<SocketAddr>(),
        )
        .await;
    });

    let mode = match shape {
        RequestShape::UnknownId => "unknown-id/ws-tcp",
        RequestShape::ValidForStopped => "stopped-engine/ws-tcp",
    };
    let mut violations = Vec::new();
    for (method, template) in ws_routes {
        let uri = request_uri(method, template, shape);
        let label = format!("{mode} {method} {template}");
        let resp = send_ws_upgrade_over_tcp(addr, &uri, None).await;
        match check_response(&label, resp).await {
            Err(err) => violations.push(err),
            Ok(checked)
                if checked.status == StatusCode::BAD_REQUEST
                    || checked.reason == Some(Reason::Invalid) =>
            {
                violations.push(format!(
                    "{label}: answered {} invalid ({:?}) over TCP upgrade; fix its URI or query parameters in request_uri",
                    checked.status, checked.body
                ));
            }
            Ok(checked) if checked.status == StatusCode::SWITCHING_PROTOCOLS => {
                // Also exercise a cross-origin refusal on routes that otherwise upgrade.
                let refusal_label = format!("{label} (cross-origin)");
                let refusal =
                    send_ws_upgrade_over_tcp(addr, &uri, Some("http://evil.example.com")).await;
                if let Err(err) = check_response(&refusal_label, refusal).await {
                    violations.push(err);
                }
            }
            Ok(_) => {}
        }
    }
    serve_task.abort();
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

#[derive(Clone, Copy, PartialEq, Eq)]
enum WalkOrder {
    Forward,
    Reversed,
}

async fn walk_live_engine_routes(order: WalkOrder) -> Vec<String> {
    let tmp = dux_core::test_scratch::ScratchDir::new();
    let engine = seeded_engine_for_walk(tmp.path());
    let handle = spawn_test_engine(engine, &tmp);
    let (app, raw_routes) = build_app_and_routes(handle, Router::<AppState>::new(), test_params());
    let mut routes = discover_routes(&raw_routes).await;
    if order == WalkOrder::Reversed {
        routes.reverse();
    }

    let mut violations = walk_routes(
        &app,
        &routes,
        ROUTE_BODIES,
        RequestShape::UnknownId,
        Transport::Http,
    )
    .await;

    let tmp_sock = dux_core::test_scratch::ScratchDir::new();
    let sock_engine = seeded_engine_for_walk(tmp_sock.path());
    let sock_handle = spawn_test_engine(sock_engine, &tmp_sock);
    let (sock_app, sock_raw) =
        build_app_and_routes(sock_handle, Router::<AppState>::new(), test_params());
    let mut sock_routes = discover_routes(&sock_raw).await;
    if order == WalkOrder::Reversed {
        sock_routes.reverse();
    }
    violations.extend(
        walk_routes(
            &sock_app,
            &sock_routes,
            ROUTE_BODIES,
            RequestShape::UnknownId,
            Transport::ControlSocket,
        )
        .await,
    );
    violations.extend(walk_ws_routes_over_tcp(app.clone(), &routes, RequestShape::UnknownId).await);

    if order == WalkOrder::Forward {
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
    }
    violations
}

async fn walk_stopped_engine_routes(order: WalkOrder) -> Vec<String> {
    let tmp_stopped = dux_core::test_scratch::ScratchDir::new();
    let stopped_engine = seeded_engine_for_walk(tmp_stopped.path());
    let stopped_handle = spawn_test_engine(stopped_engine, &tmp_stopped);
    let (stopped_app, stopped_raw) = build_app_and_routes(
        stopped_handle.clone(),
        Router::<AppState>::new(),
        test_params(),
    );
    let mut stopped_routes = discover_routes(&stopped_raw).await;
    if order == WalkOrder::Reversed {
        stopped_routes.reverse();
    }
    stopped_handle.shutdown().await;

    let mut violations = walk_routes(
        &stopped_app,
        &stopped_routes,
        ROUTE_BODIES,
        RequestShape::ValidForStopped,
        Transport::Http,
    )
    .await;
    violations.extend(
        walk_routes(
            &stopped_app,
            &stopped_routes,
            ROUTE_BODIES,
            RequestShape::ValidForStopped,
            Transport::ControlSocket,
        )
        .await,
    );
    violations.extend(
        walk_ws_routes_over_tcp(
            stopped_app.clone(),
            &stopped_routes,
            RequestShape::ValidForStopped,
        )
        .await,
    );
    violations
}

#[tokio::test]
async fn every_route_answers_within_the_scheme_for_unknown_ids_and_a_stopped_engine() {
    let mut violations = Vec::new();
    for order in [WalkOrder::Forward, WalkOrder::Reversed] {
        violations.extend(walk_live_engine_routes(order).await);
        violations.extend(walk_stopped_engine_routes(order).await);
    }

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
    let handle = spawn_test_engine(engine, &tmp);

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

    let (app, raw_routes) = build_app_and_routes(handle, extra, test_params());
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
    let probe_bodies: &[RouteBody] =
        &[("POST", "/api/v1/probe-wrong-status/{id}", BodySpec::Empty)];
    let violations = walk_routes(
        &app,
        &probe_only,
        probe_bodies,
        RequestShape::UnknownId,
        Transport::Http,
    )
    .await;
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

#[tokio::test]
async fn a_json_body_route_answering_bare_after_reading_fails_and_scheme_passes() {
    #[derive(serde::Deserialize)]
    struct ProbeBody {
        name: String,
    }

    let tmp = dux_core::test_scratch::ScratchDir::new();
    let engine = seeded_engine_for_walk(tmp.path());
    let handle = spawn_test_engine(engine, &tmp);

    let extra = Router::<AppState>::new()
        .route(
            "/api/v1/probe-json-bare/{id}",
            post(
                |crate::rest_common::DuxJson(body): crate::rest_common::DuxJson<ProbeBody>| async move {
                    let _ = body.name;
                    (StatusCode::NOT_FOUND, "unknown session").into_response()
                },
            ),
        )
        .route(
            "/api/v1/probe-json-scheme/{id}",
            post(
                |crate::rest_common::DuxJson(body): crate::rest_common::DuxJson<ProbeBody>| async move {
                    let _ = body.name;
                    crate::answer::unknown(Subject::Session).into_response()
                },
            ),
        );

    let (app, raw_routes) = build_app_and_routes(handle, extra, test_params());
    let routes = discover_routes(&raw_routes).await;

    let bare_route: Vec<(Method, String)> = routes
        .iter()
        .filter(|(_, p)| p == "/api/v1/probe-json-bare/{id}")
        .cloned()
        .collect();
    assert_eq!(bare_route.len(), 1, "bare probe route must be discovered");
    let bare_bodies: &[RouteBody] = &[(
        "POST",
        "/api/v1/probe-json-bare/{id}",
        BodySpec::json(r#"{"name":"probe"}"#),
    )];

    for (shape, transport) in [
        (RequestShape::UnknownId, Transport::Http),
        (RequestShape::UnknownId, Transport::ControlSocket),
        (RequestShape::ValidForStopped, Transport::Http),
        (RequestShape::ValidForStopped, Transport::ControlSocket),
    ] {
        let violations = walk_routes(&app, &bare_route, bare_bodies, shape, transport).await;
        assert_eq!(violations.len(), 1, "{violations:?}");
        assert!(
            violations[0].contains("/api/v1/probe-json-bare/{id}")
                && violations[0].contains("lacks"),
            "{violations:?}"
        );
    }

    let scheme_route: Vec<(Method, String)> = routes
        .iter()
        .filter(|(_, p)| p == "/api/v1/probe-json-scheme/{id}")
        .cloned()
        .collect();
    assert_eq!(
        scheme_route.len(),
        1,
        "scheme probe route must be discovered"
    );
    let scheme_bodies: &[RouteBody] = &[(
        "POST",
        "/api/v1/probe-json-scheme/{id}",
        BodySpec::json(r#"{"name":"probe"}"#),
    )];

    for (shape, transport) in [
        (RequestShape::UnknownId, Transport::Http),
        (RequestShape::UnknownId, Transport::ControlSocket),
        (RequestShape::ValidForStopped, Transport::Http),
        (RequestShape::ValidForStopped, Transport::ControlSocket),
    ] {
        let violations = walk_routes(&app, &scheme_route, scheme_bodies, shape, transport).await;
        assert!(violations.is_empty(), "{violations:?}");
    }

    assert_probe_body_table_guards(&app, &scheme_route).await;
}

async fn assert_probe_body_table_guards(app: &Router, scheme_route: &[(Method, String)]) {
    // Missing from body table -> fails naming the route and what to add.
    let missing = walk_routes(
        app,
        scheme_route,
        &[],
        RequestShape::UnknownId,
        Transport::Http,
    )
    .await;
    assert_eq!(missing.len(), 1, "{missing:?}");
    assert!(
        missing[0].contains("POST /api/v1/probe-json-scheme/{id}")
            && missing[0].contains("missing from ROUTE_BODIES"),
        "{missing:?}"
    );

    // Wrong method in body table -> fails naming both the missing POST and unserved PUT.
    let wrong_method_bodies: &[RouteBody] = &[(
        "PUT",
        "/api/v1/probe-json-scheme/{id}",
        BodySpec::json(r#"{"name":"probe"}"#),
    )];
    let wrong_method = walk_routes(
        app,
        scheme_route,
        wrong_method_bodies,
        RequestShape::UnknownId,
        Transport::Http,
    )
    .await;
    assert_eq!(wrong_method.len(), 2, "{wrong_method:?}");
    assert!(
        wrong_method
            .iter()
            .any(|v| v.contains("POST /api/v1/probe-json-scheme/{id}") && v.contains("missing")),
        "{wrong_method:?}"
    );
    assert!(
        wrong_method
            .iter()
            .any(|v| v.contains("PUT /api/v1/probe-json-scheme/{id}") && v.contains("not served")),
        "{wrong_method:?}"
    );

    // Body rejected by DuxJson -> fails instead of stopping silently at validation.
    let bad_body: &[RouteBody] = &[(
        "POST",
        "/api/v1/probe-json-scheme/{id}",
        BodySpec::json("{}"),
    )];
    let rejected = walk_routes(
        app,
        scheme_route,
        bad_body,
        RequestShape::UnknownId,
        Transport::Http,
    )
    .await;
    assert_eq!(rejected.len(), 1, "{rejected:?}");
    assert!(
        rejected[0].contains("/api/v1/probe-json-scheme/{id}")
            && rejected[0].contains("400 Bad Request invalid"),
        "{rejected:?}"
    );
}

// ── Source scan keeping non-2xx StatusCode:: inside answer.rs and auth/ ──────

const ALLOWED_STATUS_CONSTS: &[&str] = &[
    "OK",
    "CREATED",
    "NO_CONTENT",
    "PARTIAL_CONTENT",
    "SWITCHING_PROTOCOLS",
    "NOT_MODIFIED",
];

const ALLOWED_STATUS_NUMS: &[u16] = &[101, 200, 201, 204, 206, 304];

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

fn is_ident_char(b: u8) -> bool {
    b.is_ascii_alphanumeric() || b == b'_'
}

/// Collect every local identifier that refers to `StatusCode` via `use ... as`
/// or `type Alias = ...StatusCode;`.
fn collect_status_code_names(non_test_code: &str) -> Vec<String> {
    let mut names = vec!["StatusCode".to_string()];

    // Match `...StatusCode as Alias` across lines (e.g., `use http::{StatusCode as S};`).
    let mut tokens = Vec::new();
    let bytes = non_test_code.as_bytes();
    let mut i = 0;
    while i < bytes.len() {
        if is_ident_char(bytes[i]) {
            let start = i;
            while i < bytes.len() && is_ident_char(bytes[i]) {
                i += 1;
            }
            tokens.push(&non_test_code[start..i]);
        } else if bytes[i] == b':' && i + 1 < bytes.len() && bytes[i + 1] == b':' {
            tokens.push("::");
            i += 2;
        } else if matches!(bytes[i], b'=' | b';' | b',' | b'{' | b'}') {
            tokens.push(&non_test_code[i..=i]);
            i += 1;
        } else {
            i += 1;
        }
    }

    let mut changed = true;
    while changed {
        changed = false;
        for idx in 0..tokens.len() {
            // `StatusCode as Alias`
            if idx + 2 < tokens.len()
                && names.iter().any(|n| n == tokens[idx])
                && tokens[idx + 1] == "as"
                && tokens[idx + 2]
                    .bytes()
                    .next()
                    .is_some_and(|b| b.is_ascii_alphabetic() || b == b'_')
            {
                let alias = tokens[idx + 2];
                if !names.iter().any(|n| n == alias) {
                    names.push(alias.to_string());
                    changed = true;
                }
            }
            // `type Alias = [path::]*StatusCode;`
            if tokens[idx] == "type"
                && idx + 3 < tokens.len()
                && tokens[idx + 2] == "="
                && tokens[idx + 1]
                    .bytes()
                    .next()
                    .is_some_and(|b| b.is_ascii_alphabetic() || b == b'_')
            {
                let mut end = idx + 3;
                while end < tokens.len() && tokens[end] != ";" {
                    end += 1;
                }
                if end > idx + 3 && end < tokens.len() {
                    let rhs = &tokens[idx + 3..end];
                    let last = rhs[rhs.len() - 1];
                    let path_only = rhs
                        .iter()
                        .all(|&t| t == "::" || t.bytes().all(is_ident_char));
                    if path_only && names.iter().any(|n| n == last) {
                        let alias = tokens[idx + 1];
                        if !names.iter().any(|n| n == alias) {
                            names.push(alias.to_string());
                            changed = true;
                        }
                    }
                }
            }
        }
    }
    names
}

/// Parse a Rust integer literal such as `404`, `404u16`, `500_u16`, or `0x194`.
fn parse_rust_status_literal(arg: &str) -> Option<u16> {
    let trimmed = arg.trim();
    if trimmed.is_empty() {
        return None;
    }
    let without_suffix = trimmed
        .strip_suffix("u16")
        .or_else(|| trimmed.strip_suffix("u32"))
        .or_else(|| trimmed.strip_suffix("usize"))
        .or_else(|| trimmed.strip_suffix("i32"))
        .or_else(|| trimmed.strip_suffix("u64"))
        .unwrap_or(trimmed)
        .trim_end_matches('_');
    if let Some(hex) = without_suffix
        .strip_prefix("0x")
        .or_else(|| without_suffix.strip_prefix("0X"))
    {
        let clean: String = hex.chars().filter(|&c| c != '_').collect();
        u16::from_str_radix(&clean, 16).ok()
    } else if without_suffix
        .bytes()
        .all(|b| b.is_ascii_digit() || b == b'_')
    {
        let clean: String = without_suffix.chars().filter(|&c| c != '_').collect();
        clean.parse::<u16>().ok()
    } else {
        None
    }
}

/// Whether `arg` names an allowed status constant (e.g. `StatusCode::OK` or `S::OK`).
fn is_allowed_status_arg(arg: &str, status_names: &[String]) -> bool {
    let trimmed = arg.trim();
    if let Some(num) = parse_rust_status_literal(trimmed) {
        return ALLOWED_STATUS_NUMS.contains(&num);
    }
    let Some((prefix, ident)) = trimmed.rsplit_once("::") else {
        return false;
    };
    let type_name = prefix.rsplit("::").next().unwrap_or(prefix).trim();
    status_names.iter().any(|n| n == type_name) && ALLOWED_STATUS_CONSTS.contains(&ident.trim())
}

/// Return every `(1-based line_no, raw_line, masked_code)` outside `#[cfg(test)]` items.
fn non_test_code_lines<'a>(source: &'a str, masked: &'a str) -> Vec<(usize, &'a str, &'a str)> {
    let mut non_test_lines = Vec::new();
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

        non_test_lines.push((idx + 1, raw_line, code));
    }
    non_test_lines
}

/// Find non-2xx and hand-built 202 status constructions in non-test lines of
/// `source`, including aliased `StatusCode` imports, `from_u16`, numeric
/// `.status(...)` calls, `Response::builder().status(...)`, and `.status_mut()`.
fn scan_disallowed_status_codes(path: &str, source: &str) -> Vec<String> {
    let masked = mask_non_code(source);
    let non_test_lines = non_test_code_lines(source, &masked);

    let joined_code: String = non_test_lines
        .iter()
        .map(|(_, _, code)| *code)
        .collect::<Vec<_>>()
        .join("\n");
    let status_names = collect_status_code_names(&joined_code);

    let mut hits = Vec::new();
    let mut in_response_builder = false;
    for (line_no, raw_line, code) in non_test_lines {
        let mut line_flagged = false;
        let mut flag = || {
            if !line_flagged {
                hits.push(format!("{path}:{line_no}: {}", raw_line.trim()));
                line_flagged = true;
            }
        };

        for name in &status_names {
            let needle = format!("{name}::");
            let mut search = code;
            let mut offset = 0;
            while let Some(pos) = search.find(&needle) {
                let abs = offset + pos;
                let word_start = abs == 0 || !is_ident_char(code.as_bytes()[abs - 1]);
                if word_start {
                    let before = code[..abs].trim_end();
                    let after = &code[abs + needle.len()..];
                    let ident: String = after
                        .chars()
                        .take_while(|c| *c == '_' || c.is_ascii_alphanumeric())
                        .collect();
                    let after_ident = after[ident.len()..].trim_start();
                    let is_comparison = before.ends_with("==")
                        || before.ends_with("!=")
                        || after_ident.starts_with("==")
                        || after_ident.starts_with("!=");
                    if !is_comparison && !ALLOWED_STATUS_CONSTS.contains(&ident.as_str()) {
                        flag();
                    }
                }
                let step = pos + needle.len();
                search = &search[step..];
                offset += step;
            }
        }

        if code.contains("Response::builder") {
            in_response_builder = true;
        }

        let mut search = code;
        while let Some(pos) = search.find(".status(") {
            let rest = &search[pos + ".status(".len()..];
            let mut depth = 1usize;
            let mut arg_end = rest.len();
            for (k, ch) in rest.char_indices() {
                match ch {
                    '(' => depth += 1,
                    ')' => {
                        depth -= 1;
                        if depth == 0 {
                            arg_end = k;
                            break;
                        }
                    }
                    _ => {}
                }
            }
            let arg = rest[..arg_end].trim();
            if !arg.is_empty() {
                if let Some(num) = parse_rust_status_literal(arg) {
                    if !ALLOWED_STATUS_NUMS.contains(&num) {
                        flag();
                    }
                } else if in_response_builder && !is_allowed_status_arg(arg, &status_names) {
                    flag();
                }
            }
            search = &search[pos + ".status(".len()..];
        }

        if code.contains(".status_mut(") {
            flag();
        }

        if code.contains(';') {
            in_response_builder = false;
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

#[test]
fn status_code_scanner_catches_numeric_aliased_and_202_statuses() {
    let bad_sample = r"
use axum::http::{HeaderMap, StatusCode as S};
type Code = axum::http::StatusCode;

fn bare_202() -> StatusCode { StatusCode::ACCEPTED }
fn numeric_builder() { let _ = Response::builder().status(404u16); }
fn numeric_202() { let _ = Response::builder().status(202); }
fn numeric_var(code: u16) { let _ = Response::builder().status(code); }
fn detached_numeric(b: Builder) { let _ = b.status(500_u16); }
fn from_u16_call() { let _ = StatusCode::from_u16(404); }
fn aliased_use() -> S { S::NOT_FOUND }
fn aliased_202() -> S { S::ACCEPTED }
fn aliased_type() -> Code { Code::BAD_REQUEST }
fn mutate_status(r: &mut Response) { *r.status_mut() = StatusCode::OK; }
";
    let hits = scan_disallowed_status_codes("bad.rs", bad_sample);
    for expected in [
        "StatusCode::ACCEPTED",
        "status(404u16)",
        "status(202)",
        "status(code)",
        "status(500_u16)",
        "StatusCode::from_u16(404)",
        "S::NOT_FOUND",
        "S::ACCEPTED",
        "Code::BAD_REQUEST",
        "status_mut()",
    ] {
        assert!(
            hits.iter().any(|h| h.contains(expected)),
            "scanner missed {expected:?}; hits={hits:?}"
        );
    }

    let ok_sample = r"
use axum::http::StatusCode as S;
fn ok_const() -> StatusCode { StatusCode::OK }
fn created_const() -> StatusCode { StatusCode::CREATED }
fn no_content_const() -> StatusCode { StatusCode::NO_CONTENT }
fn switching_const() -> StatusCode { StatusCode::SWITCHING_PROTOCOLS }
fn not_modified_const() -> StatusCode { StatusCode::NOT_MODIFIED }
fn ok_builder() { let _ = Response::builder().status(StatusCode::OK); }
fn ok_builder_num() { let _ = Response::builder().status(200); }
fn compare_alias(s: S) -> bool { s == S::NOT_FOUND || s != S::ACCEPTED }
fn unrelated_suffix() { let _ = FS::NOT_FOUND; }
fn domain_status(auth: &Auth) { let _ = auth.status(&req); }
fn getter(r: &Response) -> StatusCode { r.status() }
";
    let ok_hits = scan_disallowed_status_codes("ok.rs", ok_sample);
    assert!(
        ok_hits.is_empty(),
        "scanner raised false alarms: {ok_hits:?}"
    );
}

#[tokio::test]
async fn walk_failure_messages_name_the_route_and_say_what_to_do() {
    let tmp = dux_core::test_scratch::ScratchDir::new();
    let engine = seeded_engine_for_walk(tmp.path());
    let handle = spawn_test_engine(engine, &tmp);

    let extra = Router::<AppState>::new()
        .route(
            "/api/v1/probe-msg-missing-reason",
            get(|| async { (StatusCode::BAD_REQUEST, "bare refusal").into_response() }),
        )
        .route(
            "/api/v1/probe-msg-wrong-status",
            get(|| async {
                let mut headers = HeaderMap::new();
                headers.insert(REASON_HEADER, HeaderValue::from_static("refused"));
                (StatusCode::BAD_REQUEST, headers, "mismatch").into_response()
            }),
        )
        .route(
            "/api/v1/probe-msg-unknown-reason",
            get(|| async {
                let mut headers = HeaderMap::new();
                headers.insert(REASON_HEADER, HeaderValue::from_static("not-a-reason"));
                (StatusCode::BAD_REQUEST, headers, "unknown reason").into_response()
            }),
        )
        .route(
            "/api/v1/probe-msg-missing-subject",
            get(|| async {
                let mut headers = HeaderMap::new();
                headers.insert(REASON_HEADER, HeaderValue::from_static("unknown"));
                (StatusCode::NOT_FOUND, headers, "missing subject").into_response()
            }),
        )
        .route(
            "/api/v1/probe-msg-bare-202",
            post(|| async { (StatusCode::ACCEPTED, "accepted").into_response() }),
        );

    let (app, raw_routes) = build_app_and_routes(handle, extra, test_params());
    let probe_routes: Vec<(Method, String)> = discover_routes(&raw_routes)
        .await
        .into_iter()
        .filter(|(_, p)| p.starts_with("/api/v1/probe-msg-"))
        .collect();
    let probe_bodies: &[RouteBody] = &[("POST", "/api/v1/probe-msg-bare-202", BodySpec::Empty)];
    let violations = walk_routes(
        &app,
        &probe_routes,
        probe_bodies,
        RequestShape::UnknownId,
        Transport::Http,
    )
    .await;

    assert_eq!(violations.len(), 5, "{violations:?}");
    for (route, guidance) in [
        ("/api/v1/probe-msg-missing-reason", "answer.rs"),
        ("/api/v1/probe-msg-wrong-status", "answer.rs"),
        ("/api/v1/probe-msg-unknown-reason", "Reason"),
        ("/api/v1/probe-msg-missing-subject", "answer::"),
        ("/api/v1/probe-msg-bare-202", "answer::accepted"),
    ] {
        assert!(
            violations
                .iter()
                .any(|v| v.contains(route) && v.contains(guidance)),
            "expected a violation naming {route:?} with guidance {guidance:?}; got {violations:?}"
        );
    }
}

#[tokio::test]
async fn walk_sends_requests_in_the_given_order_and_passes_reversed() {
    let seen = std::sync::Arc::new(std::sync::Mutex::new(Vec::<&'static str>::new()));
    let seen_short = std::sync::Arc::clone(&seen);
    let seen_long = std::sync::Arc::clone(&seen);

    let tmp = dux_core::test_scratch::ScratchDir::new();
    let engine = seeded_engine_for_walk(tmp.path());
    let handle = spawn_test_engine(engine, &tmp);
    let extra = Router::<AppState>::new()
        .route(
            "/api/v1/probe-order",
            get(move || {
                let seen_short = std::sync::Arc::clone(&seen_short);
                async move {
                    seen_short.lock().unwrap().push("short");
                    StatusCode::OK
                }
            }),
        )
        .route(
            "/api/v1/probe-order/deeper",
            get(move || {
                let seen_long = std::sync::Arc::clone(&seen_long);
                async move {
                    seen_long.lock().unwrap().push("long");
                    StatusCode::OK
                }
            }),
        );

    let (app, _) = build_app_and_routes(handle, extra, test_params());
    let short_first = vec![
        (Method::GET, "/api/v1/probe-order".to_string()),
        (Method::GET, "/api/v1/probe-order/deeper".to_string()),
    ];
    let violations = walk_routes(
        &app,
        &short_first,
        &[],
        RequestShape::UnknownId,
        Transport::Http,
    )
    .await;
    assert!(violations.is_empty(), "{violations:?}");
    assert_eq!(
        *seen.lock().unwrap(),
        vec!["short", "long"],
        "walk_routes must walk routes in the order given"
    );

    seen.lock().unwrap().clear();
    let long_first: Vec<_> = short_first.into_iter().rev().collect();
    let violations = walk_routes(
        &app,
        &long_first,
        &[],
        RequestShape::UnknownId,
        Transport::Http,
    )
    .await;
    assert!(violations.is_empty(), "{violations:?}");
    assert_eq!(
        *seen.lock().unwrap(),
        vec!["long", "short"],
        "walk_routes must respect reversed route order"
    );
}

#[tokio::test]
#[should_panic(expected = "disagrees with x-dux-reason")]
async fn build_app_contract_layer_panics_on_status_reason_mismatch() {
    let tmp = dux_core::test_scratch::ScratchDir::new();
    let engine = seeded_engine_for_walk(tmp.path());
    let handle = spawn_test_engine(engine, &tmp);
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
async fn build_app_contract_layer_panics_on_bare_202() {
    let tmp = dux_core::test_scratch::ScratchDir::new();
    let engine = seeded_engine_for_walk(tmp.path());
    let handle = spawn_test_engine(engine, &tmp);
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
