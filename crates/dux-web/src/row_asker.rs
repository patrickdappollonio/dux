//! Who an HTTP request asks as when it would change a driven row, and the one
//! answer every such refusal gets. [`identify`] keeps the asker in a task local
//! the engine reads; a refusal becomes `423 Locked` with the engine's sentence.

use std::sync::{Arc, Mutex};

use axum::extract::Request;
use axum::middleware::Next;
use axum::response::{IntoResponse, Response};

use dux_core::client::stated::{DONE_HEADER, FIELD_HEADER, NOT_TRIED_HEADER};
use dux_core::pty_owners::PageId;

use crate::rest_common::{ForceConnectedQuery, RouteRejection};

/// Names the pages a request acts as, comma separated: the sender's own, and for
/// an editor tab the page that opened it. A page id is a capability.
pub(crate) const PAGE_HEADER: &str = "x-dux-page";

/// The most pages one request may name; the rest are not read.
const MAX_PAGES: usize = 4;

tokio::task_local! {
    static ASKING: RowAsker;
}

/// Who is asking for a change to a row, and where its refusal is left.
#[derive(Clone, Debug, Default)]
pub(crate) struct RowAsker {
    /// The pages the request names, empty for a client that names none.
    pages: Vec<PageId>,
    /// Whether the request said to go ahead over everybody.
    force: bool,
    refused: Arc<Mutex<Option<dux_core::prose::Prose>>>,
}

impl RowAsker {
    /// The asker of the request this task is answering, or a client with no
    /// connection when it is answering none.
    pub(crate) fn current() -> Self {
        ASKING.try_with(Clone::clone).unwrap_or_default()
    }

    /// The asker a terminal socket of `page` is: that page, or a client
    /// naming none. A socket has no request to say more, so it never forces.
    pub(crate) fn of_socket(page: Option<PageId>) -> Self {
        Self {
            pages: page.into_iter().collect(),
            ..Self::default()
        }
    }

    /// Who the engine judges this asker's change to a driven row as.
    pub(crate) fn asker(&self) -> dux_core::attachments::Asker {
        if self.pages.is_empty() {
            dux_core::attachments::Asker::Nobody
        } else {
            dux_core::attachments::Asker::Pages(self.pages.clone())
        }
    }

    /// Whether the request said to go ahead over everybody.
    pub(crate) fn forces(&self) -> bool {
        self.force
    }

    /// The engine refused this asker's change with `prose`. The first
    /// refusal of a request is the one it is answered with.
    pub(crate) fn refuse(&self, prose: dux_core::prose::Prose) {
        self.refusal().get_or_insert(prose);
    }

    /// Reword the refusal this request will be answered with, for a route that
    /// applied part of the request before the refusal; answers whether there was one.
    pub(crate) fn amend_refusal(&self, reword: impl FnOnce(&str) -> String) -> bool {
        let mut refusal = self.refusal();
        match refusal.as_ref().map(|prose| reword(&prose.plain())) {
            Some(reworded) => {
                *refusal = Some(dux_core::prose::Prose::new().text(reworded));
                true
            }
            None => false,
        }
    }

    fn refusal(&self) -> std::sync::MutexGuard<'_, Option<dux_core::prose::Prose>> {
        self.refused
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }
}

/// `423 Locked` with the engine's sentence: another device drives the row.
pub(crate) fn driven_refusal(sentence: &str) -> RouteRejection {
    driven(sentence).into_response().into()
}

/// [`driven_refusal`] with the engine's prose, so the browser draws the driving
/// device and the agent or terminal it drives as chips.
pub(crate) fn driven_prose_refusal(prose: &dux_core::prose::Prose) -> RouteRejection {
    with_json_body(driven_prose(prose), prose).into()
}

fn driven(sentence: &str) -> crate::answer::Answer {
    crate::answer::Answer::new(dux_core::answer::Reason::Driven, sentence)
}

fn driven_prose(prose: &dux_core::prose::Prose) -> crate::answer::Answer {
    crate::answer::Answer::prose(dux_core::answer::Reason::Driven, prose.clone())
}

/// `answer` with `prose` also sent as JSON, which is the only body a browser
/// draws the names in it as chips from.
fn with_json_body(answer: crate::answer::Answer, prose: &dux_core::prose::Prose) -> Response {
    let mut response = answer.into_response();
    let body = serde_json::json!({
        "error": dux_core::answer::Reason::Driven.token(),
        "message": prose.plain(),
        "segments": prose.segments(),
    });
    response.headers_mut().insert(
        axum::http::header::CONTENT_TYPE,
        axum::http::HeaderValue::from_static("application/json"),
    );
    *response.body_mut() = axum::body::Body::from(body.to_string());
    response
}

/// The well-formed page ids in the request's [`PAGE_HEADER`], read from its raw
/// bytes entry by entry so one malformed entry costs only itself.
fn named_pages(headers: &axum::http::HeaderMap) -> Vec<PageId> {
    headers
        .get_all(PAGE_HEADER)
        .iter()
        .flat_map(|value| value.as_bytes().split(|byte| *byte == b','))
        .filter_map(|entry| PageId::parse(std::str::from_utf8(entry).ok()?.trim()))
        .take(MAX_PAGES)
        .collect()
}

/// Run the request with its asker set, and answer any change the engine
/// refused because another device drives the row, keeping the fields the
/// route's own answer says it applied before the refusal and never tried.
pub(crate) async fn identify(request: Request, next: Next) -> Response {
    let asker = RowAsker {
        pages: named_pages(request.headers()),
        // Read for every route, its own reader or not: where the route does
        // not read it, going ahead over a driver is its only effect.
        force: axum::extract::Query::<ForceConnectedQuery>::try_from_uri(request.uri())
            .is_ok_and(|axum::extract::Query(force)| force.over_everybody()),
        refused: Arc::default(),
    };
    let answered = asker.clone();
    let response = ASKING.scope(asker, next.run(request)).await;
    let Some(refusal) = answered.refusal().clone() else {
        return response;
    };
    let list = |name: &str| -> Vec<String> {
        response
            .headers()
            .get(name)
            .and_then(|value| value.to_str().ok())
            .map_or_else(Vec::new, |value| {
                value
                    .split(',')
                    .map(str::trim)
                    .filter(|part| !part.is_empty())
                    .map(str::to_string)
                    .collect()
            })
    };
    let mut done = Vec::new();
    for token in list(DONE_HEADER) {
        if let Some(part) = dux_core::answer::DonePart::parse(&token) {
            done.push(part);
        } else {
            dux_core::logger::warn(&format!(
                "ignoring undeclared {DONE_HEADER} value {token:?}"
            ));
        }
    }
    let mut refused = driven_prose(&refusal)
        .done(done)
        .not_tried(list(NOT_TRIED_HEADER));
    if let Some(field) = list(FIELD_HEADER).into_iter().next() {
        refused = refused.field(field);
    }
    with_json_body(refused, &refusal)
}

#[cfg(test)]
mod tests {
    use super::*;
    use axum::Router;
    use axum::body::Body;
    use axum::http::{HeaderValue, StatusCode};
    use axum::middleware::from_fn;
    use axum::routing::post;
    use tower::ServiceExt as _;

    #[tokio::test]
    async fn unknown_done_header_word_is_ignored_without_panicking() {
        let app = Router::new()
            .route(
                "/test",
                post(|| async {
                    RowAsker::current().refuse(
                        dux_core::prose::Prose::new().text("Another device drives this row."),
                    );
                    let mut resp = StatusCode::CONFLICT.into_response();
                    resp.headers_mut().insert(
                        DONE_HEADER,
                        HeaderValue::from_static("title, undeclared-word, provider"),
                    );
                    resp
                }),
            )
            .layer(from_fn(identify));

        let response = app
            .oneshot(
                Request::builder()
                    .method("POST")
                    .uri("/test")
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();

        assert_eq!(response.status(), StatusCode::LOCKED);
        assert_eq!(
            response
                .headers()
                .get(dux_core::answer::REASON_HEADER)
                .and_then(|v| v.to_str().ok()),
            Some("driven")
        );
        assert_eq!(
            response
                .headers()
                .get(DONE_HEADER)
                .and_then(|v| v.to_str().ok()),
            Some("title,provider")
        );
        let body = axum::body::to_bytes(response.into_body(), usize::MAX)
            .await
            .unwrap();
        let body: serde_json::Value = serde_json::from_slice(&body).expect("the JSON body");
        assert_eq!(body["message"], "Another device drives this row.");
        assert_eq!(body["error"], "driven");
    }

    /// The engine's sentence reaches the browser as JSON, whose `segments` are
    /// the parts it draws the driving device and the agent as chips from.
    #[tokio::test]
    async fn a_refused_change_keeps_the_names_in_the_engines_sentence_as_parts() {
        let app = Router::new()
            .route(
                "/test",
                post(|| async {
                    RowAsker::current().refuse(
                        dux_core::prose::Prose::new()
                            .text("The agent ")
                            .name("feat")
                            .text(" is driven from ")
                            .name("Firefox on Linux")
                            .text("."),
                    );
                    StatusCode::CONFLICT.into_response()
                }),
            )
            .layer(from_fn(identify));

        let response = app
            .oneshot(
                Request::builder()
                    .method("POST")
                    .uri("/test")
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(response.status(), StatusCode::LOCKED);
        let body = axum::body::to_bytes(response.into_body(), usize::MAX)
            .await
            .unwrap();
        let body: serde_json::Value = serde_json::from_slice(&body).expect("the JSON body");
        assert_eq!(
            body["message"],
            "The agent feat is driven from Firefox on Linux."
        );
        let segments: Vec<dux_core::prose::ProseSegment> =
            serde_json::from_value(body["segments"].clone()).expect("the sentence's parts");
        let names: Vec<String> = segments
            .iter()
            .filter_map(|segment| match segment {
                dux_core::prose::ProseSegment::Name { name, .. } => Some(name.clone()),
                dux_core::prose::ProseSegment::Text(_) => None,
            })
            .collect();
        assert_eq!(names, vec!["feat", "Firefox on Linux"]);
    }
}
