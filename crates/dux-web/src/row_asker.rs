//! Who an HTTP request asks as when it would change a driven row, and the one
//! answer every such refusal gets. [`identify`] keeps the asker in a task local
//! the engine reads; a refusal becomes `423 Locked` with the engine's sentence.

use std::sync::{Arc, Mutex};

use axum::extract::Request;
use axum::http::StatusCode;
use axum::middleware::Next;
use axum::response::{IntoResponse, Response};

use dux_core::client::stated::{Failure, Stated};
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
    refused: Arc<Mutex<Option<String>>>,
    /// The failure the request's reply states to a program, when it is not an
    /// ordinary refusal.
    unanswered: Arc<Mutex<Option<Failure>>>,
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

    /// The engine refused this asker's change with `sentence`. The first
    /// refusal of a request is the one it is answered with.
    pub(crate) fn refuse(&self, sentence: String) {
        self.refusal().get_or_insert(sentence);
    }

    /// Reword the refusal this request will be answered with, for a route that
    /// applied part of the request before the refusal; answers whether there was one.
    pub(crate) fn amend_refusal(&self, reword: impl FnOnce(&str) -> String) -> bool {
        let mut refusal = self.refusal();
        match refusal.as_deref().map(reword) {
            Some(reworded) => {
                *refusal = Some(reworded);
                true
            }
            None => false,
        }
    }

    /// The change this request made failed as `failure`, which the reply states
    /// in its headers whatever its status and body are.
    pub(crate) fn state_failure(&self, failure: Failure) {
        if failure != Failure::Refused {
            *self
                .unanswered
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner) = Some(failure);
        }
    }

    fn refusal(&self) -> std::sync::MutexGuard<'_, Option<String>> {
        self.refused
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }
}

/// `423 Locked` with the engine's sentence: another device drives the row.
pub(crate) fn driven_refusal(sentence: &str) -> RouteRejection {
    (StatusCode::LOCKED, sentence.to_string())
        .into_response()
        .into()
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
/// refused because another device drives the row.
pub(crate) async fn identify(request: Request, next: Next) -> Response {
    let asker = RowAsker {
        pages: named_pages(request.headers()),
        // Read for every route, its own reader or not: where the route does
        // not read it, going ahead over a driver is its only effect.
        force: axum::extract::Query::<ForceConnectedQuery>::try_from_uri(request.uri())
            .is_ok_and(|axum::extract::Query(force)| force.over_everybody()),
        refused: Arc::default(),
        unanswered: Arc::default(),
    };
    let answered = asker.clone();
    let response = ASKING.scope(asker, next.run(request)).await;
    let refusal = answered.refusal().clone();
    let unanswered = *answered
        .unanswered
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    match (refusal, unanswered) {
        (Some(sentence), _) => driven_refusal(&sentence).into_response(),
        (None, Some(failure)) => crate::rest_common::with_stated(
            response,
            &Stated {
                failure,
                field: None,
                done: Vec::new(),
                not_tried: Vec::new(),
            },
        ),
        (None, None) => response,
    }
}
