//! `GET /api/v1/operations/{id}`: how a change a client asked for ended, read
//! from the engine's registry. `?wait_seconds=N` waits for the outcome, capped at
//! [`MAX_WAIT`]; an unknown id is `404 unknown` with subject `operation`.

use std::time::{Duration, Instant};

use axum::{
    Json, Router,
    extract::State,
    response::{IntoResponse, Response},
    routing::get,
};
use dux_core::answer::Subject;
use serde::Deserialize;

use crate::rest_common::{DuxPath as Path, DuxQuery, id_within_bound};
use crate::server::AppState;

/// The longest a single read waits for an outcome.
pub const MAX_WAIT: Duration = Duration::from_secs(25);

/// How often a waiting read looks at the record again.
const POLL: Duration = Duration::from_millis(100);

pub(crate) fn routes() -> Router<AppState> {
    Router::new().route("/api/v1/operations/{id}", get(get_operation))
}

#[derive(Deserialize)]
struct WaitQuery {
    #[serde(default)]
    wait_seconds: u64,
}

async fn get_operation(
    State(state): State<AppState>,
    Path(id): Path<String>,
    DuxQuery(query): DuxQuery<WaitQuery>,
) -> Response {
    if !id_within_bound(&id) {
        return unknown_operation();
    }
    let deadline = wait_deadline(Instant::now(), query.wait_seconds);
    // While this core hands the engine over, answer the record as it stands rather
    // than hold the reply into a teardown; the client polls the next core by id.
    let mut handing_over = state.hand_over.subscribe();
    loop {
        let Some(view) = state.engine.operations().view(&id, Instant::now()) else {
            return unknown_operation();
        };
        if view.state.is_final() || Instant::now() >= deadline || *handing_over.borrow_and_update()
        {
            return Json(view).into_response();
        }
        tokio::select! {
            () = tokio::time::sleep(POLL) => {}
            _ = handing_over.changed() => {}
        }
    }
}

/// When a read asked at `now` to wait `wait_seconds` answers at the latest.
fn wait_deadline(now: Instant, wait_seconds: u64) -> Instant {
    now + Duration::from_secs(wait_seconds).min(MAX_WAIT)
}

fn unknown_operation() -> Response {
    crate::answer::unknown(Subject::Operation).into_response()
}

#[cfg(test)]
mod tests {
    use axum::body::Body;
    use axum::http::{Request, StatusCode};
    use dux_core::operations::{OperationKind, OperationPolicy};
    use dux_core::statusline::StatusTone;
    use tower::ServiceExt;

    use super::*;

    const POLICY: OperationPolicy = OperationPolicy {
        unknown_after: Duration::from_secs(60),
        retention: Duration::from_secs(60),
    };

    async fn get_full(
        app: axum::Router,
        uri: &str,
    ) -> (StatusCode, axum::http::HeaderMap, serde_json::Value) {
        let resp = app
            .oneshot(Request::builder().uri(uri).body(Body::empty()).unwrap())
            .await
            .unwrap();
        let status = resp.status();
        let headers = resp.headers().clone();
        let bytes = axum::body::to_bytes(resp.into_body(), 64 * 1024)
            .await
            .unwrap();
        (status, headers, serde_json::from_slice(&bytes).unwrap())
    }

    async fn get(app: axum::Router, uri: &str) -> (StatusCode, serde_json::Value) {
        let (status, _, body) = get_full(app, uri).await;
        (status, body)
    }

    #[test]
    fn a_wait_asked_past_the_cap_is_cut_to_twenty_five_seconds() {
        let now = Instant::now();
        assert_eq!(wait_deadline(now, 1000), now + Duration::from_secs(25));
        assert_eq!(wait_deadline(now, 3), now + Duration::from_secs(3));
    }

    #[tokio::test]
    async fn an_id_nobody_opened_is_unknown() {
        let (_tmp, app) = crate::test_support::router_no_auth();
        let (status, headers, body) =
            get_full(app, "/api/v1/operations/op-404?wait_seconds=5").await;
        assert_eq!(status, StatusCode::NOT_FOUND);
        assert_eq!(
            headers
                .get(dux_core::answer::REASON_HEADER)
                .and_then(|v| v.to_str().ok()),
            Some("unknown")
        );
        assert_eq!(
            headers
                .get(dux_core::answer::SUBJECT_HEADER)
                .and_then(|v| v.to_str().ok()),
            Some("operation")
        );
        assert_eq!(body["error"], "unknown");
        assert!(body["message"].as_str().is_some_and(|m| m.ends_with('.')));
    }

    #[tokio::test]
    async fn a_malformed_wait_query_is_invalid() {
        let (_tmp, app) = crate::test_support::router_no_auth();
        let (status, headers, body) =
            get_full(app, "/api/v1/operations/op-1?wait_seconds=nope").await;
        assert_eq!(status, StatusCode::BAD_REQUEST);
        assert_eq!(
            headers
                .get(dux_core::answer::REASON_HEADER)
                .and_then(|v| v.to_str().ok()),
            Some("invalid")
        );
        assert_eq!(body["error"], "invalid");
    }

    #[tokio::test]
    async fn a_found_operation_answers_200_in_every_state() {
        let tmp = dux_core::test_scratch::ScratchDir::new();
        let handle = crate::test_support::test_engine_handle(tmp.path());
        let app = crate::server::router(handle.clone());
        let operations = handle.operations().clone();
        let now = Instant::now();

        operations.open("op-run", OperationKind::TabClose, POLICY, now);
        operations.open(
            "op-unk",
            OperationKind::TabClose,
            OperationPolicy {
                unknown_after: Duration::ZERO,
                retention: Duration::from_secs(60),
            },
            now,
        );
        operations.open("op-ok", OperationKind::TabClose, POLICY, now);
        operations.finish("op-ok", StatusTone::Info, "Done.", None, now);
        operations.open("op-fail", OperationKind::TabClose, POLICY, now);
        operations.finish("op-fail", StatusTone::Error, "Failed.", None, now);
        operations.open("op-part", OperationKind::TabClose, POLICY, now);
        operations.note(
            "op-part",
            &dux_core::operations::OperationNotes {
                removed: vec!["t1".to_string()],
                ..Default::default()
            },
        );
        operations.finish("op-part", StatusTone::Warning, "Partly.", None, now);

        for (id, want) in [
            ("op-run", "running"),
            ("op-unk", "unknown"),
            ("op-ok", "succeeded"),
            ("op-fail", "failed"),
            ("op-part", "partial"),
        ] {
            let (status, body) = get(app.clone(), &format!("/api/v1/operations/{id}")).await;
            assert_eq!(status, StatusCode::OK, "{id}: {body}");
            assert_eq!(body["state"], want, "{id}: {body}");
        }
    }

    #[tokio::test]
    async fn a_wait_answers_when_the_record_ends_and_a_short_wait_answers_it_running() {
        let tmp = dux_core::test_scratch::ScratchDir::new();
        let handle = crate::test_support::test_engine_handle(tmp.path());
        let app = crate::server::router(handle.clone());
        let operations = handle.operations().clone();
        operations.open("op-w", OperationKind::TabClose, POLICY, Instant::now());

        let (status, body) = get(app.clone(), "/api/v1/operations/op-w").await;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(body["state"], "running", "no wait answers at once");

        let finisher = operations.clone();
        tokio::spawn(async move {
            tokio::time::sleep(Duration::from_millis(300)).await;
            finisher.finish("op-w", StatusTone::Info, "Closed.", None, Instant::now());
        });
        let started = Instant::now();
        let (status, body) = get(app, "/api/v1/operations/op-w?wait_seconds=20").await;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(body["state"], "succeeded");
        assert_eq!(body["message"], "Closed.");
        assert!(
            started.elapsed() < Duration::from_secs(10),
            "the wait ends with the record, not at its limit: {:?}",
            started.elapsed()
        );
    }
}
