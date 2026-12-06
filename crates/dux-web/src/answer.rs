//! The one builder of an answer that is not a 2xx: an [`Answer`] names its
//! [`Reason`], which fixes the status, and its sentence; it carries the reason
//! in `x-dux-reason`, the same reason as the body's `error`, and the headers
//! the scheme allows beside it. A 202 that holds an operation record is
//! [`record`].

use axum::http::{HeaderName, HeaderValue, StatusCode, header};
use axum::response::{IntoResponse, Response};
use dux_core::answer::{REASON_HEADER, Reason, SUBJECT_HEADER, Subject};
use dux_core::client::stated::{DONE_HEADER, FIELD_HEADER, NOT_TRIED_HEADER, OPERATION_HEADER};
use dux_core::prose::{Prose, ProseSegment};

/// An answer that is not a 2xx, as [`IntoResponse`] writes it.
#[derive(Clone, Debug, PartialEq)]
#[must_use]
pub struct Answer {
    reason: Reason,
    message: String,
    segments: Option<Vec<ProseSegment>>,
    subject: Option<Subject>,
    field: Option<String>,
    done: Vec<String>,
    not_tried: Vec<String>,
    operation: Option<String>,
    retry_after: Option<u64>,
    data: serde_json::Map<String, serde_json::Value>,
}

impl Answer {
    /// `reason`, said in `message`.
    pub fn new(reason: Reason, message: impl Into<String>) -> Self {
        Self {
            reason,
            message: message.into(),
            segments: None,
            subject: None,
            field: None,
            done: Vec::new(),
            not_tried: Vec::new(),
            operation: None,
            retry_after: None,
            data: serde_json::Map::new(),
        }
    }

    /// `reason`, said in a sentence that names things, so the browser draws
    /// each name as a chip.
    pub fn prose(reason: Reason, prose: Prose) -> Self {
        let message = prose.plain();
        Self {
            segments: Some(prose.into_segments()),
            ..Self::new(reason, message)
        }
    }

    /// What kind of thing an [`Reason::Unknown`] or [`Reason::Changed`] answer is about.
    pub fn subject(mut self, subject: Subject) -> Self {
        debug_assert!(
            matches!(self.reason, Reason::Unknown | Reason::Changed),
            "{:?} names no subject",
            self.reason
        );
        self.subject = Some(subject);
        self
    }

    /// The request field to blame.
    pub fn field(mut self, field: impl Into<String>) -> Self {
        self.field = Some(field.into());
        self
    }

    /// The request fields or parts applied before the answer's stop.
    pub fn done(mut self, done: impl IntoIterator<Item = impl Into<String>>) -> Self {
        self.done = done.into_iter().map(Into::into).collect();
        self
    }

    /// The request fields after the stop that were never tried.
    pub fn not_tried(mut self, not_tried: impl IntoIterator<Item = impl Into<String>>) -> Self {
        self.not_tried = not_tried.into_iter().map(Into::into).collect();
        self
    }

    /// The operation record the answer names: the one in the way, or the one a
    /// half-saved change ended.
    pub fn operation(mut self, id: impl Into<String>) -> Self {
        self.operation = Some(id.into());
        self
    }

    /// How many seconds to wait before sending the same request again.
    pub fn retry_after(mut self, seconds: u64) -> Self {
        debug_assert!(
            matches!(
                self.reason,
                Reason::InTheWay
                    | Reason::NotSent
                    | Reason::AtCapacity
                    | Reason::Unavailable
                    | Reason::RateLimited
            ),
            "{:?} carries no wait",
            self.reason
        );
        self.retry_after = Some(seconds);
        self
    }

    /// A field of the body beside `error`, `message` and `segments`, for what
    /// the reason carries (`blockers`, `existing_branch`, `conflict`, ...).
    pub fn data(mut self, key: &str, value: impl serde::Serialize) -> Self {
        debug_assert!(
            !matches!(key, "error" | "message" | "segments"),
            "{key} is the envelope's own"
        );
        self.data.insert(
            key.to_string(),
            serde_json::to_value(value).unwrap_or_default(),
        );
        self
    }
}

impl IntoResponse for Answer {
    fn into_response(self) -> Response {
        let status = StatusCode::from_u16(self.reason.status())
            .expect("every reason's status is a valid HTTP status");
        let mut headers = vec![(
            HeaderName::from_static(REASON_HEADER),
            self.reason.token().to_string(),
        )];
        if let Some(subject) = self.subject {
            headers.push((
                HeaderName::from_static(SUBJECT_HEADER),
                subject.token().to_string(),
            ));
        }
        if let Some(field) = self.field {
            headers.push((HeaderName::from_static(FIELD_HEADER), field));
        }
        if !self.done.is_empty() {
            headers.push((HeaderName::from_static(DONE_HEADER), self.done.join(",")));
        }
        if !self.not_tried.is_empty() {
            headers.push((
                HeaderName::from_static(NOT_TRIED_HEADER),
                self.not_tried.join(","),
            ));
        }
        if let Some(operation) = self.operation {
            headers.push((HeaderName::from_static(OPERATION_HEADER), operation));
        }
        if let Some(seconds) = self.retry_after {
            headers.push((header::RETRY_AFTER, seconds.to_string()));
        }
        // A row another device drives is answered with its one sentence alone,
        // which the browser shows as it is.
        let mut response = if self.reason == Reason::Driven {
            (status, self.message).into_response()
        } else {
            let mut body = serde_json::Map::new();
            body.insert("error".to_string(), self.reason.token().into());
            body.insert("message".to_string(), self.message.into());
            if let Some(segments) = self.segments {
                body.insert(
                    "segments".to_string(),
                    serde_json::to_value(segments).unwrap_or_default(),
                );
            }
            body.extend(self.data);
            (status, axum::Json(body)).into_response()
        };
        for (name, value) in headers {
            if let Ok(value) = HeaderValue::from_str(&value) {
                response.headers_mut().insert(name, value);
            }
        }
        response
    }
}

/// 404: no `subject` by that name or id.
pub fn unknown(subject: Subject) -> Answer {
    let what = match subject {
        Subject::Session => "agent",
        Subject::Project => "project",
        Subject::Tab => "tab",
        Subject::Terminal => "terminal",
        Subject::TerminalRow => "terminal row",
        Subject::Operation => "operation",
        Subject::Macro => "macro",
        Subject::EnvVar => "environment variable",
        Subject::PullRequest => "pull request",
        Subject::Worktree => "worktree",
        Subject::Folder => "folder",
        Subject::File => "file",
        Subject::StartupLog => "startup log",
        Subject::ReleaseNotes => "release note",
        Subject::ServerLog => "server log",
        Subject::Route => "route",
        Subject::List => "list",
        Subject::Set => "set",
        Subject::ConfigFile => "config file",
        Subject::Password => "password",
        Subject::Paths => "path",
    };
    Answer::new(
        Reason::Unknown,
        format!(
            "dux has no such {what}: it may have been removed. Reload to see what is there now."
        ),
    )
    .subject(subject)
}

/// 503: the request never reached the engine, so nothing changed.
pub fn not_sent() -> Answer {
    Answer::new(
        Reason::NotSent,
        format!(
            "dux could not hand the request to its engine, so nothing was changed. {}",
            dux_core::answer::NOT_SENT_ADVICE
        ),
    )
}

/// 500: the blocking task that does `what` panicked or was cancelled.
pub fn task_failed(what: &str, error: &tokio::task::JoinError) -> Answer {
    Answer::new(
        Reason::Failed,
        format!("dux could not finish {what}: its task stopped ({error}). Try again."),
    )
}

/// The answer to a file system failure about a `subject`: missing is 404,
/// already there or the wrong kind of entry is 422, a bad name is 400, and
/// anything else is dux's own failure.
pub fn from_io(error: &std::io::Error, subject: Subject) -> Answer {
    use std::io::ErrorKind;
    let message = error.to_string();
    match error.kind() {
        ErrorKind::NotFound => Answer::new(Reason::Unknown, message).subject(subject),
        ErrorKind::AlreadyExists
        | ErrorKind::IsADirectory
        | ErrorKind::NotADirectory
        | ErrorKind::DirectoryNotEmpty => Answer::new(Reason::Refused, message),
        ErrorKind::InvalidInput => Answer::new(Reason::Invalid, message),
        _ => Answer::new(Reason::Failed, message),
    }
}

/// 202: dux accepted the change, and `record` holds how it stands.
pub fn record(record: &dux_core::operations::OperationView) -> Response {
    (
        StatusCode::ACCEPTED,
        [
            (
                header::LOCATION,
                format!("/api/v1/operations/{}", record.id),
            ),
            (HeaderName::from_static(OPERATION_HEADER), record.id.clone()),
        ],
        axum::Json(record),
    )
        .into_response()
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::ErrorKind;

    async fn read(answer: impl IntoResponse) -> (StatusCode, axum::http::HeaderMap, Vec<u8>) {
        let response = answer.into_response();
        let status = response.status();
        let headers = response.headers().clone();
        let body = axum::body::to_bytes(response.into_body(), usize::MAX)
            .await
            .unwrap();
        (status, headers, body.to_vec())
    }

    fn header<'a>(headers: &'a axum::http::HeaderMap, name: &str) -> Option<&'a str> {
        headers.get(name).map(|value| value.to_str().unwrap())
    }

    #[tokio::test]
    async fn an_answer_carries_its_reason_in_the_status_the_header_and_the_body() {
        let (status, headers, body) = read(
            Answer::prose(
                Reason::InTheWay,
                Prose::new()
                    .text("Another change holds ")
                    .name("main")
                    .text("."),
            )
            .field("provider")
            .done(["title"])
            .not_tried(["env", "startup_command"])
            .operation("op-4")
            .retry_after(2)
            .data("holder", serde_json::json!({ "kind": "agent.push" })),
        )
        .await;
        assert_eq!(status, StatusCode::CONFLICT);
        assert_eq!(header(&headers, REASON_HEADER), Some("in-the-way"));
        assert_eq!(header(&headers, FIELD_HEADER), Some("provider"));
        assert_eq!(header(&headers, DONE_HEADER), Some("title"));
        assert_eq!(
            header(&headers, NOT_TRIED_HEADER),
            Some("env,startup_command")
        );
        assert_eq!(header(&headers, OPERATION_HEADER), Some("op-4"));
        assert_eq!(header(&headers, "retry-after"), Some("2"));
        assert_eq!(header(&headers, SUBJECT_HEADER), None);
        assert_eq!(header(&headers, "content-type"), Some("application/json"));
        let body: serde_json::Value = serde_json::from_slice(&body).unwrap();
        assert_eq!(
            body,
            serde_json::json!({
                "error": "in-the-way",
                "message": "Another change holds main.",
                "segments": ["Another change holds ", { "name": "main", "quoted": false }, "."],
                "holder": { "kind": "agent.push" },
            })
        );

        let (status, headers, body) =
            read(Answer::new(Reason::Changed, "The list changed.").subject(Subject::List)).await;
        assert_eq!(status, StatusCode::CONFLICT);
        assert_eq!(header(&headers, SUBJECT_HEADER), Some("list"));
        for absent in [
            FIELD_HEADER,
            DONE_HEADER,
            NOT_TRIED_HEADER,
            OPERATION_HEADER,
            "retry-after",
        ] {
            assert_eq!(header(&headers, absent), None, "{absent}");
        }
        assert_eq!(
            serde_json::from_slice::<serde_json::Value>(&body).unwrap(),
            serde_json::json!({ "error": "changed", "message": "The list changed." })
        );
    }

    #[tokio::test]
    async fn every_reason_answers_its_own_status() {
        for reason in Reason::ALL {
            let (status, headers, _) = read(Answer::new(reason, "Said.")).await;
            assert_eq!(status.as_u16(), reason.status(), "{reason:?}");
            assert_eq!(header(&headers, REASON_HEADER), Some(reason.token()));
        }
    }

    #[tokio::test]
    async fn a_driven_answer_is_one_plain_sentence() {
        let (status, headers, body) = read(
            Answer::new(Reason::Driven, "This agent is being driven from a phone.").done(["title"]),
        )
        .await;
        assert_eq!(status, StatusCode::LOCKED);
        assert_eq!(header(&headers, REASON_HEADER), Some("driven"));
        assert_eq!(header(&headers, DONE_HEADER), Some("title"));
        assert!(
            header(&headers, "content-type").is_some_and(|kind| kind.starts_with("text/plain")),
            "{headers:?}"
        );
        assert_eq!(body, b"This agent is being driven from a phone.");
    }

    #[tokio::test]
    async fn the_shared_answers_name_their_reason() {
        let (status, headers, body) = read(unknown(Subject::Tab)).await;
        assert_eq!(status, StatusCode::NOT_FOUND);
        assert_eq!(header(&headers, REASON_HEADER), Some("unknown"));
        assert_eq!(header(&headers, SUBJECT_HEADER), Some("tab"));
        let body: serde_json::Value = serde_json::from_slice(&body).unwrap();
        assert!(body["message"].as_str().unwrap().contains("tab"), "{body}");

        let (status, headers, body) = read(not_sent()).await;
        assert_eq!(status, StatusCode::SERVICE_UNAVAILABLE);
        assert_eq!(header(&headers, REASON_HEADER), Some("not-sent"));
        let body: serde_json::Value = serde_json::from_slice(&body).unwrap();
        assert!(
            body["message"]
                .as_str()
                .unwrap()
                .ends_with(dux_core::answer::NOT_SENT_ADVICE),
            "{body}"
        );

        let panicked = tokio::spawn(async { panic!("boom") }).await.unwrap_err();
        let (status, headers, body) = read(task_failed("the file read", &panicked)).await;
        assert_eq!(status, StatusCode::INTERNAL_SERVER_ERROR);
        assert_eq!(header(&headers, REASON_HEADER), Some("failed"));
        let body: serde_json::Value = serde_json::from_slice(&body).unwrap();
        assert!(
            body["message"].as_str().unwrap().contains("the file read"),
            "{body}"
        );

        for (kind, status, reason, subject) in [
            (ErrorKind::NotFound, 404, "unknown", Some("file")),
            (ErrorKind::AlreadyExists, 422, "refused", None),
            (ErrorKind::IsADirectory, 422, "refused", None),
            (ErrorKind::NotADirectory, 422, "refused", None),
            (ErrorKind::DirectoryNotEmpty, 422, "refused", None),
            (ErrorKind::InvalidInput, 400, "invalid", None),
            (ErrorKind::PermissionDenied, 500, "failed", None),
            (ErrorKind::StorageFull, 500, "failed", None),
            (ErrorKind::Other, 500, "failed", None),
        ] {
            let error = std::io::Error::new(kind, "the disk said no");
            let (got, headers, body) = read(from_io(&error, Subject::File)).await;
            assert_eq!(got.as_u16(), status, "{kind:?}");
            assert_eq!(header(&headers, REASON_HEADER), Some(reason), "{kind:?}");
            assert_eq!(header(&headers, SUBJECT_HEADER), subject, "{kind:?}");
            let body: serde_json::Value = serde_json::from_slice(&body).unwrap();
            assert!(
                body["message"]
                    .as_str()
                    .unwrap()
                    .contains("the disk said no"),
                "{kind:?}: {body}"
            );
        }
    }

    #[tokio::test]
    async fn an_accepted_change_answers_its_record() {
        let view = dux_core::operations::OperationView {
            id: "op-8".to_string(),
            kind: dux_core::operations::OperationKind::ConfigWrite,
            state: dux_core::operations::OperationState::Running,
            message: String::new(),
            segments: None,
            created: Vec::new(),
            removed: Vec::new(),
            parts: Vec::new(),
        };
        let (status, headers, body) = read(record(&view)).await;
        assert_eq!(status, StatusCode::ACCEPTED);
        assert_eq!(
            header(&headers, "location"),
            Some("/api/v1/operations/op-8")
        );
        assert_eq!(header(&headers, OPERATION_HEADER), Some("op-8"));
        assert_eq!(header(&headers, REASON_HEADER), None);
        assert_eq!(
            serde_json::from_slice::<serde_json::Value>(&body).unwrap(),
            serde_json::to_value(&view).unwrap()
        );
    }
}
