//! Serving the API on the control socket the lock holder binds once per process;
//! requests carry [`Arrival::Unix`], read as this machine's own user.

use std::future::Future;
use std::io;

use axum::Router;
use axum::extract::Request;
use axum::extract::connect_info::Connected;
use axum::middleware::Next;
use axum::response::{IntoResponse, Response};
use axum::serve::IncomingStream;
use dux_core::answer::{Reason, Subject};

use crate::auth::Arrival;

/// Patterns under `/api/v1/` the socket refuses, `*` standing for one segment:
/// the browser's file editor and file-drop routes.
const NOT_ON_SOCKET: &[&str] = &[
    "file-drop",
    "file",
    "sessions/*/files",
    "terminals/*/files",
    "projects/*/terminals/*/files",
];

pub(crate) fn served_on_control_socket(path: &str) -> bool {
    let Some(rest) = path.strip_prefix("/api/v1/") else {
        return false;
    };
    let segments: Vec<&str> = rest.split('/').collect();
    !NOT_ON_SOCKET.iter().any(|pattern| {
        let pattern: Vec<&str> = pattern.split('/').collect();
        segments.len() >= pattern.len()
            && pattern
                .iter()
                .zip(&segments)
                .all(|(want, got)| *want == "*" || want == got)
    })
}

/// The routes only the control socket serves: a CLI's hook reports there with
/// the secret of the launch it runs in.
const ONLY_ON_SOCKET: &[&str] = &[dux_core::conversation::report::REPORT_ROUTE];

/// Must be the outermost layer of every router: a request over the control
/// socket for a route it does not serve, and a request over any other listener
/// for a route only the socket serves, are answered 404 before anything else.
pub(crate) async fn control_socket_routes(request: Request, next: Next) -> Response {
    let path = request.uri().path();
    if crate::auth::provenance::over_control_socket(&request) {
        if !served_on_control_socket(path) {
            return not_on_control_socket();
        }
    } else if ONLY_ON_SOCKET.contains(&path) {
        return crate::answer::unknown(Subject::Route).into_response();
    }
    next.run(request).await
}

fn not_on_control_socket() -> Response {
    crate::answer::Answer::new(
        Reason::Unknown,
        "That address is not served on the control socket.",
    )
    .subject(Subject::Route)
    .into_response()
}

/// What answers a request whose path matched a route but whose HTTP method did not.
pub(crate) async fn method_not_allowed() -> Response {
    crate::answer::unknown(Subject::Route).into_response()
}

/// What answers a request no route matched, on every listener.
pub(crate) async fn fallback(request: Request) -> Response {
    if request.uri().path().starts_with("/api/") {
        return crate::answer::unknown(Subject::Route).into_response();
    }
    if crate::auth::provenance::over_control_socket(&request) {
        return not_on_control_socket();
    }
    let (parts, _) = request.into_parts();
    crate::web_assets::static_handler(&parts.uri, &parts.headers)
}

/// The control socket's listener: accepts only connections whose peer runs as
/// `uid`, closing any other before a byte of its request is read.
pub(crate) struct ControlListener {
    inner: tokio::net::UnixListener,
    uid: u32,
}

impl ControlListener {
    /// Needs an entered tokio runtime; `listener` is a clone of the bound control socket.
    pub(crate) fn new(listener: std::os::unix::net::UnixListener) -> io::Result<Self> {
        Self::for_uid(listener, dux_core::control_socket::current_uid())
    }

    /// The same, admitting `uid`. Tests use it to stand in for another user.
    pub(crate) fn for_uid(
        listener: std::os::unix::net::UnixListener,
        uid: u32,
    ) -> io::Result<Self> {
        listener.set_nonblocking(true)?;
        Ok(Self {
            inner: tokio::net::UnixListener::from_std(listener)?,
            uid,
        })
    }
}

impl axum::serve::Listener for ControlListener {
    type Io = tokio::net::UnixStream;
    type Addr = Arrival;

    async fn accept(&mut self) -> (Self::Io, Self::Addr) {
        loop {
            // axum's own accept for the inner Unix listener, its error handling included.
            let (stream, _) = axum::serve::Listener::accept(&mut self.inner).await;
            match stream.peer_cred() {
                Ok(cred) if cred.uid() == self.uid => {
                    return (stream, Arrival::Unix { uid: cred.uid() });
                }
                Ok(cred) => dux_core::logger::warn(&format!(
                    "[server] closed a control socket connection from user {}: only this \
                     dux's own user ({}) may use it",
                    cred.uid(),
                    self.uid
                )),
                Err(err) => dux_core::logger::warn(&format!(
                    "[server] closed a control socket connection whose user could not be \
                     read: {err}"
                )),
            }
        }
    }

    fn local_addr(&self) -> io::Result<Self::Addr> {
        Ok(Arrival::Unix { uid: self.uid })
    }
}

impl Connected<IncomingStream<'_, ControlListener>> for Arrival {
    fn connect_info(stream: IncomingStream<'_, ControlListener>) -> Self {
        *stream.remote_addr()
    }
}

/// A handle on the control socket `engine`'s lock holds, for a core to serve, or
/// `None` when dux runs without one; a clone that cannot be made is logged.
pub fn listener_of(engine: &dux_core::engine::Engine) -> Option<std::os::unix::net::UnixListener> {
    let socket = engine.single_instance_lock.control_socket()?;
    match socket.listener() {
        Ok(listener) => Some(listener),
        Err(err) => {
            dux_core::logger::error(&format!(
                "[server] could not hand the control socket {} to the next core: {err}. \
                 Command-line clients cannot reach this dux until it restarts.",
                socket.path().display()
            ));
            None
        }
    }
}

/// `app`, counting into `started` every request it begins handling: a request
/// counted there is one a graceful stop finishes rather than closes unread.
#[cfg(any(test, feature = "test-support"))]
pub(crate) fn counting_requests(
    app: Router,
    started: std::sync::Arc<std::sync::atomic::AtomicUsize>,
) -> Router {
    app.layer(axum::middleware::from_fn_with_state(started, count_started))
}

#[cfg(any(test, feature = "test-support"))]
async fn count_started(
    axum::extract::State(started): axum::extract::State<
        std::sync::Arc<std::sync::atomic::AtomicUsize>,
    >,
    request: Request,
    next: Next,
) -> Response {
    started.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    next.run(request).await
}

/// Serve `app` on the control socket, on the current runtime, until `stop`
/// resolves, then finish the requests already accepted. A failure ends only this task.
pub(crate) fn spawn_control_leg(
    app: Router,
    listener: std::os::unix::net::UnixListener,
    stop: impl Future<Output = ()> + Send + 'static,
) -> io::Result<tokio::task::JoinHandle<()>> {
    let listener = ControlListener::new(listener)?;
    Ok(tokio::spawn(async move {
        let served = axum::serve(
            listener,
            app.into_make_service_with_connect_info::<Arrival>(),
        )
        .with_graceful_shutdown(stop)
        .await;
        if let Err(err) = served {
            dux_core::logger::error(&format!(
                "[server] the control socket stopped serving: {err}. Command-line clients \
                 cannot reach this dux until it restarts."
            ));
        }
    }))
}

#[cfg(test)]
mod tests {
    use super::*;
    use axum::body::Body;
    use axum::http::StatusCode;
    use tower::ServiceExt;

    async fn response_over_socket(app: &Router, path: &str) -> Response {
        let mut request = Request::builder().uri(path).body(Body::empty()).unwrap();
        request
            .extensions_mut()
            .insert(axum::extract::ConnectInfo(Arrival::Unix { uid: 1000 }));
        app.clone().oneshot(request).await.unwrap()
    }

    async fn assert_unknown_route(response: Response, label: &str) {
        assert_eq!(response.status(), StatusCode::NOT_FOUND, "{label}");
        assert_eq!(
            response
                .headers()
                .get(dux_core::answer::REASON_HEADER)
                .and_then(|v| v.to_str().ok()),
            Some("unknown"),
            "{label}"
        );
        assert_eq!(
            response
                .headers()
                .get(dux_core::answer::SUBJECT_HEADER)
                .and_then(|v| v.to_str().ok()),
            Some("route"),
            "{label}"
        );
        let bytes = axum::body::to_bytes(response.into_body(), usize::MAX)
            .await
            .unwrap();
        let body: serde_json::Value = serde_json::from_slice(&bytes)
            .unwrap_or_else(|e| panic!("{label}: {e}: {}", String::from_utf8_lossy(&bytes)));
        assert_eq!(body["error"], "unknown", "{label}: {body}");
        assert!(
            body["message"].as_str().is_some_and(|m| m.ends_with('.')),
            "{label}: {body}"
        );
    }

    /// The socket serves the REST API and nothing a browser drives: no PTY or
    /// event socket, no static UI, no file editor, no file drop.
    #[tokio::test]
    async fn the_socket_serves_the_rest_routes_and_not_the_pty_sockets() {
        let (_tmp, app) = crate::test_support::router_no_auth();
        assert_eq!(
            response_over_socket(&app, "/api/v1/workspace")
                .await
                .status(),
            StatusCode::OK
        );
        for absent in [
            "/ws/sessions/s1/pty",
            "/ws/sessions/s1/tabs/t1/pty",
            "/ws/terminals/t1/pty",
            "/ws/events",
            "/",
            "/index.html",
            "/healthz",
            "/api/v1/sessions/s1/files/read",
            "/api/v1/terminals/t1/files/tree",
            "/api/v1/projects/p1/terminals/t1/files/raw",
            "/api/v1/file/read",
            "/api/v1/file-drop",
            "/api/v1/no-such-route",
        ] {
            assert_unknown_route(response_over_socket(&app, absent).await, absent).await;
        }
        // Unmatched /api/ paths over HTTP also answer 404 unknown/route in the envelope.
        for absent in ["/api/v1/no-such-route", "/api/nothing/here"] {
            let response = app
                .clone()
                .oneshot(Request::builder().uri(absent).body(Body::empty()).unwrap())
                .await
                .unwrap();
            assert_unknown_route(response, absent).await;
        }
    }

    fn serve_for(uid: u32) -> (tempfile::TempDir, std::path::PathBuf) {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("dux.sock");
        let std_listener = std::os::unix::net::UnixListener::bind(&path).unwrap();
        let listener = ControlListener::for_uid(std_listener, uid).unwrap();
        let app = Router::new().route("/api/v1/build", axum::routing::get(|| async { "ok" }));
        tokio::spawn(async move {
            let _ = axum::serve(
                listener,
                app.into_make_service_with_connect_info::<Arrival>(),
            )
            .await;
        });
        (dir, path)
    }

    /// Send one request and read whatever comes back until the server closes.
    async fn exchange(path: &std::path::Path) -> String {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};
        let mut stream = tokio::net::UnixStream::connect(path).await.unwrap();
        let _ = stream
            .write_all(b"GET /api/v1/build HTTP/1.1\r\nHost: dux\r\nConnection: close\r\n\r\n")
            .await;
        let mut answer = Vec::new();
        let _ = tokio::time::timeout(
            std::time::Duration::from_secs(5),
            stream.read_to_end(&mut answer),
        )
        .await
        .expect("the server answers or closes");
        String::from_utf8_lossy(&answer).into_owned()
    }

    /// Another user's connection is closed with nothing read or answered; this
    /// user's is served.
    #[tokio::test]
    async fn a_connection_from_another_user_is_closed_before_its_request_is_read() {
        let me = dux_core::control_socket::current_uid();
        let (_dir, mine) = serve_for(me);
        assert!(exchange(&mine).await.starts_with("HTTP/1.1 200"));

        let (_dir, theirs) = serve_for(me.wrapping_add(1));
        assert_eq!(exchange(&theirs).await, "");
    }

    #[test]
    fn the_route_set_matches_whole_segments() {
        for (path, served) in [
            ("/api/v1/filesystem", true),
            ("/api/v1/sessions/s1/terminals/t1", true),
            ("/api/v1/sessions/s1/files", false),
            ("/api/v1", false),
        ] {
            assert_eq!(served_on_control_socket(path), served, "{path}");
        }
    }

    #[tokio::test]
    async fn wrong_method_on_a_known_route_answers_unknown_route() {
        let (_tmp, app) = crate::test_support::router_no_auth();
        for (method, uri) in [
            ("DELETE", "/api/v1/workspace"),
            ("POST", "/healthz"),
            ("GET", "/api/v1/auth/login"),
        ] {
            let response = app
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
            assert_unknown_route(response, &format!("{method} {uri}")).await;
        }
        let mut req = Request::builder()
            .method("DELETE")
            .uri("/api/v1/workspace")
            .body(Body::empty())
            .unwrap();
        req.extensions_mut()
            .insert(axum::extract::ConnectInfo(Arrival::Unix { uid: 1000 }));
        let over_socket = app.oneshot(req).await.unwrap();
        assert_unknown_route(over_socket, "unix DELETE /api/v1/workspace").await;
    }
}
