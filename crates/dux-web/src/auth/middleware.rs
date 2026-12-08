//! The one auth layer around the whole router: a blocked client is refused first,
//! then a declared public route passes, then with no password everything passes,
//! then a request needing a session is refused. A refused WebSocket upgrade is
//! accepted and closed with 4401 or 4403, which a browser can report.

use axum::extract::ws::{CloseFrame, Message, WebSocketUpgrade};
use axum::extract::{ConnectInfo, FromRequestParts, Request, State};
use axum::http::{HeaderName, HeaderValue, Method, StatusCode};
use axum::middleware::Next;
use axum::response::{IntoResponse, Response};
use dux_core::answer::{REASON_HEADER, Reason};
use serde_json::json;

use super::RequestAuth;
use super::provenance::{Arrival, RequestFacts};
use crate::server::AppState;

/// Files the browser needs before it can show the login page. Static UI assets
/// are not secret.
const PUBLIC_FILES: &[&str] = &[
    "/",
    "/index.html",
    "/favicon.png",
    "/sw.js",
    "/manifest.webmanifest",
    "/offline.html",
    "/icon-192.png",
    "/icon-512.png",
    "/icon-maskable-512.png",
    "/dux-logo.png",
    "/icons.svg",
    "/healthz",
];

/// Whether a request is to a declared public route, judged by method as well as path.
pub(crate) fn is_public(method: &Method, path: &str) -> bool {
    let read = method == Method::GET || method == Method::HEAD;
    if read && (PUBLIC_FILES.contains(&path) || is_asset(path)) {
        return true;
    }
    (read && path == "/api/v1/auth/status")
        || (method == Method::POST
            && matches!(path, "/api/v1/auth/login" | "/api/v1/auth/cli-login"))
}

/// A path under `/assets/` with nothing in it that could step outside.
fn is_asset(path: &str) -> bool {
    let Some(rest) = path.strip_prefix("/assets/") else {
        return false;
    };
    let lower = rest.to_ascii_lowercase();
    !rest.is_empty() && !rest.split('/').any(|part| part == "..") && !lower.contains('%')
}

fn is_websocket_upgrade(request: &Request) -> bool {
    request
        .headers()
        .get(axum::http::header::UPGRADE)
        .is_some_and(|v| v.as_bytes().eq_ignore_ascii_case(b"websocket"))
}

fn auth_json(reason: Reason, body: serde_json::Value) -> Response {
    let status = StatusCode::from_u16(reason.status())
        .expect("every reason's status is a valid HTTP status");
    let mut response = (status, axum::Json(body)).into_response();
    response.headers_mut().insert(
        HeaderName::from_static(REASON_HEADER),
        HeaderValue::from_static(reason.token()),
    );
    response
}

/// The JSON refusals of the contract.
pub(crate) fn auth_required() -> Response {
    auth_json(Reason::AuthRequired, json!({ "error": "auth_required" }))
}

pub(crate) fn blocked() -> Response {
    auth_json(Reason::Blocked, json!({ "error": "blocked" }))
}

/// A fresh page load from a blocked address: see [`super::blocked_page`].
fn blocked_page() -> Response {
    let mut response = (
        StatusCode::FORBIDDEN,
        [(axum::http::header::CONTENT_TYPE, "text/html; charset=utf-8")],
        super::blocked_page::BLOCKED_PAGE.as_str(),
    )
        .into_response();
    response.headers_mut().insert(
        HeaderName::from_static(REASON_HEADER),
        HeaderValue::from_static(Reason::Blocked.token()),
    );
    response
}

/// Whether a request is the browser loading a page (a document
/// navigation), which reads HTML rather than the app's JSON.
fn is_document_navigation(request: &Request) -> bool {
    if !matches!(*request.method(), Method::GET | Method::HEAD) {
        return false;
    }
    let headers = request.headers();
    let navigates = headers
        .get("sec-fetch-mode")
        .is_some_and(|v| v.as_bytes().eq_ignore_ascii_case(b"navigate"));
    let wants_html = headers.get_all(axum::http::header::ACCEPT).iter().any(|v| {
        v.as_bytes()
            .windows(9)
            .any(|w| w.eq_ignore_ascii_case(b"text/html"))
    });
    navigates || wants_html
}

/// The refusal while `[server.auth]` cannot be used: only this machine and the
/// tailnet get the reason, and anyone else reads the error with no detail.
pub(crate) fn broken_body(
    detail: &str,
    classification: &super::provenance::Classification,
) -> serde_json::Value {
    use super::provenance::ClientClass;
    match classification.class {
        ClientClass::ThisMachine | ClientClass::Tailnet => {
            json!({ "error": "auth_config_invalid", "detail": detail })
        }
        ClientClass::Network | ClientClass::Internet => json!({ "error": "auth_config_invalid" }),
    }
}

pub(crate) fn broken(detail: &str, classification: &super::provenance::Classification) -> Response {
    auth_json(
        Reason::AuthConfigInvalid,
        broken_body(detail, classification),
    )
}

/// Accept the upgrade and close it with `code`, so the browser hears why.
async fn close_upgrade(request: Request, code: u16) -> Response {
    let (mut parts, _) = request.into_parts();
    if !crate::server::same_origin_allowed(&parts.headers) {
        return crate::server::cross_origin_upgrade_refused();
    }
    match WebSocketUpgrade::from_request_parts(&mut parts, &()).await {
        Ok(ws) => ws
            .on_upgrade(move |mut socket| async move {
                let _ = socket
                    .send(Message::Close(Some(CloseFrame {
                        code,
                        reason: super::socket::close_reason(code).into(),
                    })))
                    .await;
            })
            .into_response(),
        Err(rejection) => crate::answer::Answer::new(
            Reason::Invalid,
            format!(
                "Invalid WebSocket upgrade request: {}.",
                rejection.body_text()
            ),
        )
        .into_response(),
    }
}

/// The layer itself. See the module doc.
pub(crate) async fn auth_layer(
    State(state): State<AppState>,
    mut request: Request,
    next: Next,
) -> Response {
    // The serve records both ends of the connection, so handlers that want the
    // peer still read `ConnectInfo`.
    let arrival = request
        .extensions()
        .get::<ConnectInfo<Arrival>>()
        .map(|info| info.0);
    if let Some(peer) = arrival.and_then(Arrival::peer)
        && request
            .extensions()
            .get::<ConnectInfo<std::net::SocketAddr>>()
            .is_none()
    {
        request.extensions_mut().insert(ConnectInfo(peer));
    }
    let facts = RequestFacts::of(arrival, request.headers());
    let assessment = state.auth.assess(facts, request.headers()).await;
    let upgrade = is_websocket_upgrade(&request);

    if assessment.blocked {
        return if upgrade {
            close_upgrade(request, super::socket::CLOSE_BLOCKED).await
        } else if is_document_navigation(&request) {
            blocked_page()
        } else {
            blocked()
        };
    }
    state.auth.note_proxy(&assessment);
    if !is_public(request.method(), request.uri().path()) {
        if let Some(detail) = assessment.snapshot.broken.as_deref() {
            return broken(detail, &assessment.classification);
        }
        if assessment.required && assessment.session.is_none() {
            return if upgrade {
                close_upgrade(request, super::socket::CLOSE_SIGNED_OUT).await
            } else {
                auth_required()
            };
        }
    }
    request
        .extensions_mut()
        .insert(RequestAuth(std::sync::Arc::new(assessment)));
    next.run(request).await
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_the_declared_routes_and_methods_are_public() {
        for path in PUBLIC_FILES {
            assert!(is_public(&Method::GET, path), "{path}");
            assert!(is_public(&Method::HEAD, path), "{path}");
            assert!(!is_public(&Method::POST, path), "{path}");
        }
        assert!(is_public(&Method::GET, "/assets/index-abc123.js"));
        assert!(is_public(&Method::GET, "/api/v1/auth/status"));
        assert!(!is_public(&Method::POST, "/api/v1/auth/status"));
        assert!(is_public(&Method::POST, "/api/v1/auth/login"));
        assert!(!is_public(&Method::GET, "/api/v1/auth/login"));
        assert!(is_public(&Method::POST, "/api/v1/auth/cli-login"));
        assert!(!is_public(&Method::GET, "/api/v1/auth/cli-login"));
        for protected in [
            "/api/v1/auth/logout",
            "/api/v1/auth/cli-logout",
            "/api/v1/auth/password",
            "/api/v1/auth/dismiss-no-auth-warning",
            "/api/v1/projects",
            "/api/v1/bootstrap",
            "/ws/events",
            "/agent/x",
            "/assets/",
            "/assets/../api/v1/projects",
            "/assets/%2e%2e/api/v1/projects",
            "/index.html/",
            "//index.html",
        ] {
            assert!(!is_public(&Method::GET, protected), "{protected}");
        }
    }
}
