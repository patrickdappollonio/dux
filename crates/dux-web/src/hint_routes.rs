//! The web's teaching hints: whether one may show now, and forgetting every
//! count so they show again. The counts live in SQLite; see [`dux_core::hints`].

use axum::{
    Json, Router,
    extract::State,
    http::StatusCode,
    response::{IntoResponse, Response},
    routing::post,
};
use serde::Deserialize;

use dux_core::answer::Reason;
use dux_core::hints::TeachingHint;

use crate::answer::Answer;
use crate::engine_actor::NotDone;
use crate::rest_common::DuxJson;
use crate::server::AppState;

/// The hint routes.
pub fn routes() -> Router<AppState> {
    Router::new()
        .route("/api/v1/hints/claim", post(claim_hint))
        .route("/api/v1/hints/reset", post(reset_hints))
}

/// `POST /api/v1/hints/claim` body.
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct ClaimBody {
    hint: TeachingHint,
}

/// `POST /api/v1/hints/claim`. Answers `{"show": true}` when the hint may show
/// now, which counts it as shown, and `{"show": false}` once it has shown
/// `ui.hint_toast_limit` times.
async fn claim_hint(State(state): State<AppState>, DuxJson(body): DuxJson<ClaimBody>) -> Response {
    match state.engine.claim_hint(body.hint).await {
        Ok(show) => Json(serde_json::json!({ "show": show })).into_response(),
        Err(not_done) => not_done_answer(not_done, "count the hint as shown").into_response(),
    }
}

/// `POST /api/v1/hints/reset`. Forgets every hint's count, so each shows again.
async fn reset_hints(State(state): State<AppState>) -> Response {
    match state.engine.reset_hints().await {
        Ok(()) => StatusCode::OK.into_response(),
        Err(not_done) => {
            not_done_answer(not_done, "forget how often the hints were shown").into_response()
        }
    }
}

/// The answer to a hint request the engine did not do; `doing` completes
/// "Could not ...".
fn not_done_answer(not_done: NotDone, doing: &str) -> Answer {
    match not_done {
        NotDone::Said(err) => {
            dux_core::logger::warn(&format!("[server] could not {doing}: {err}"));
            Answer::new(
                Reason::Failed,
                format!("Could not {doing}. Try again; dux's log has the details."),
            )
        }
        NotDone::NotSent => crate::answer::not_sent(),
        NotDone::NoAnswer => crate::answer::no_answer(),
    }
}

#[cfg(test)]
mod tests {
    use axum::http::Request;
    use tower::ServiceExt;

    use crate::test_support::router_no_auth;

    async fn post(app: &axum::Router, uri: &str, body: &str) -> (u16, serde_json::Value) {
        let resp = app
            .clone()
            .oneshot(
                Request::builder()
                    .method("POST")
                    .uri(uri)
                    .header("content-type", "application/json")
                    .body(axum::body::Body::from(body.to_string()))
                    .unwrap(),
            )
            .await
            .unwrap();
        let status = resp.status().as_u16();
        let bytes = axum::body::to_bytes(resp.into_body(), usize::MAX)
            .await
            .unwrap();
        (status, serde_json::from_slice(&bytes).unwrap_or_default())
    }

    async fn set_limit(app: &axum::Router, limit: u32) {
        let resp = app
            .clone()
            .oneshot(
                Request::builder()
                    .method("PATCH")
                    .uri("/api/v1/config/settings")
                    .header("content-type", "application/json")
                    .body(axum::body::Body::from(format!(
                        r#"{{"ui":{{"hint_toast_limit":{limit}}}}}"#
                    )))
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(resp.status(), 200);
    }

    async fn claims(app: &axum::Router, hint: &str, tries: usize) -> Vec<bool> {
        let mut shown = Vec::new();
        for _ in 0..tries {
            let (status, json) = post(
                app,
                "/api/v1/hints/claim",
                &format!(r#"{{"hint":"{hint}"}}"#),
            )
            .await;
            assert_eq!(status, 200, "{json}");
            shown.push(json["show"].as_bool().expect("a show answer"));
        }
        shown
    }

    #[tokio::test]
    async fn a_hint_shows_up_to_the_configured_limit_until_the_counts_are_reset() {
        let (_tmp, app) = router_no_auth();
        set_limit(&app, 2).await;
        assert_eq!(claims(&app, "link_forward", 3).await, [true, true, false]);
        assert_eq!(claims(&app, "mouse_capture", 1).await, [true]);

        let (status, _) = post(&app, "/api/v1/hints/reset", "").await;
        assert_eq!(status, 200);
        assert_eq!(claims(&app, "link_forward", 3).await, [true, true, false]);
    }

    #[tokio::test]
    async fn a_limit_of_zero_never_shows_a_hint() {
        let (_tmp, app) = router_no_auth();
        set_limit(&app, 0).await;
        assert_eq!(claims(&app, "mouse_capture", 2).await, [false, false]);
    }

    #[tokio::test]
    async fn an_unknown_hint_is_refused_as_invalid() {
        let (_tmp, app) = router_no_auth();
        let (status, json) = post(&app, "/api/v1/hints/claim", r#"{"hint":"nope"}"#).await;
        assert_eq!(status, 400, "{json}");
        assert_eq!(json["error"], "invalid");
    }
}
