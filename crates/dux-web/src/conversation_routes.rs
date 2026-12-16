//! `POST /api/v1/conversation-reports`: a CLI's hook, through
//! `dux report-conversation`, tells dux which conversation its tab shows.
//!
//! Only the control socket serves it (`control_socket::control_socket_routes`
//! answers 404 on every other listener). The body carries the secret of the
//! launch the hook runs in; the engine judges it, and a report with an unknown
//! secret gets the same empty 204 as a good one, so the answer tells a caller
//! nothing about which secrets are live.

use axum::{
    Router,
    extract::State,
    http::StatusCode,
    response::{IntoResponse, Response},
    routing::post,
};
use dux_core::conversation::report::{REPORT_ROUTE, SocketReport};

use crate::rest_common::DuxJson;
use crate::server::AppState;

pub(crate) fn routes() -> Router<AppState> {
    Router::new().route(REPORT_ROUTE, post(conversation_report))
}

/// Hand the report to the engine, and answer 204 once it is judged.
async fn conversation_report(
    State(state): State<AppState>,
    DuxJson(report): DuxJson<SocketReport>,
) -> Response {
    match state.engine.conversation_report(report).await {
        Ok(()) => StatusCode::NO_CONTENT.into_response(),
        Err(unanswered) => crate::answer::Answer::from(unanswered).into_response(),
    }
}

#[cfg(test)]
mod tests {
    use axum::body::Body;
    use axum::extract::Request;
    use axum::http::StatusCode;
    use tower::ServiceExt;

    use crate::auth::Arrival;

    fn report_request(body: &str) -> Request {
        Request::builder()
            .method("POST")
            .uri("/api/v1/conversation-reports")
            .header("content-type", "application/json")
            .body(Body::from(body.to_string()))
            .unwrap()
    }

    fn over_socket(mut request: Request) -> Request {
        request
            .extensions_mut()
            .insert(axum::extract::ConnectInfo(Arrival::Unix { uid: 1000 }));
        request
    }

    const UNKNOWN: &str = r#"{"token":"anUnknownSecret0123456789abcdefgh","cli":"codex","event":"used","id":"abc","time_ms":1}"#;

    #[tokio::test]
    async fn the_route_answers_204_on_the_socket_and_404_elsewhere() {
        let (_tmp, app) = crate::test_support::router_no_auth();
        let over_socket = app
            .clone()
            .oneshot(over_socket(report_request(UNKNOWN)))
            .await
            .unwrap();
        assert_eq!(over_socket.status(), StatusCode::NO_CONTENT);
        let body = axum::body::to_bytes(over_socket.into_body(), usize::MAX)
            .await
            .unwrap();
        assert!(body.is_empty(), "an unknown secret gets an empty answer");

        let over_http = app.oneshot(report_request(UNKNOWN)).await.unwrap();
        assert_eq!(over_http.status(), StatusCode::NOT_FOUND);
    }
}
