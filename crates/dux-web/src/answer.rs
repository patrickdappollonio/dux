//! The one builder of an answer that is not a 2xx: an [`Answer`] names its
//! [`Reason`], which fixes the status, and its sentence; it carries the reason
//! in `x-dux-reason`, the same reason as the body's `error`, and the headers
//! the scheme allows beside it. A 202 that holds an operation record is
//! [`record`].

use axum::http::{HeaderName, HeaderValue, StatusCode, header};
use axum::response::{IntoResponse, Response};
use dux_core::answer::{DonePart, REASON_HEADER, Reason, SUBJECT_HEADER, Subject};
use dux_core::client::stated::{
    ACCEPTED_HEADER, ACCEPTED_WITHOUT_RECORD, DONE_HEADER, FIELD_HEADER, NOT_TRIED_HEADER,
    OPERATION_HEADER,
};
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
    done: Vec<DonePart>,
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

    /// `reason`, carrying a [`dux_core::status_text::StatusText`] as built,
    /// keeping its segments when it has them.
    pub fn status_text(reason: Reason, text: dux_core::status_text::StatusText) -> Self {
        let (message, segments) = text.into_parts();
        let mut answer = Self::new(reason, message);
        if let Some(segments) = segments {
            answer = answer.segments(segments);
        }
        answer
    }

    /// The parts the sentence was built from, so the browser draws each name
    /// as a chip; they spell the sentence the answer already says.
    pub fn segments(mut self, segments: Vec<ProseSegment>) -> Self {
        debug_assert_eq!(
            Prose::from_segments(segments.clone()).plain(),
            self.message,
            "the segments spell another sentence"
        );
        self.segments = Some(segments);
        self
    }

    /// `sentence` appended after the answer's own, its names still drawn as
    /// chips when the answer had them.
    pub fn with_sentence(mut self, sentence: &str) -> Self {
        self.message.push_str(sentence);
        self.segments = self.segments.map(|segments| {
            Prose::from_segments(segments)
                .text(sentence)
                .into_segments()
        });
        self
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
        let field = field.into();
        debug_assert!(header_safe(&field), "{field:?} cannot be a header value");
        self.field = Some(field);
        self
    }

    /// The declared parts applied before the answer's stop.
    pub fn done(mut self, done: impl IntoIterator<Item = DonePart>) -> Self {
        self.done = done.into_iter().collect();
        self
    }

    /// The request fields after the stop that were never tried.
    pub fn not_tried(mut self, not_tried: impl IntoIterator<Item = impl Into<String>>) -> Self {
        self.not_tried = not_tried.into_iter().map(Into::into).collect();
        debug_assert!(
            self.not_tried.iter().all(|part| header_safe(part)),
            "{:?} cannot be a header value",
            self.not_tried
        );
        self
    }

    /// The operation record the answer names: the one in the way, or the one a
    /// half-saved change ended.
    pub fn operation(mut self, id: impl Into<String>) -> Self {
        let id = id.into();
        debug_assert!(header_safe(&id), "{id:?} cannot be a header value");
        self.operation = Some(id);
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
        let value = serde_json::to_value(value);
        debug_assert!(value.is_ok(), "{key} does not serialize: {value:?}");
        self.data.insert(
            key.to_string(),
            value.unwrap_or_else(|error| {
                dux_core::logger::warn(&format!("answer data {key} left as null: {error}"));
                serde_json::Value::Null
            }),
        );
        self
    }
}

/// Whether `value` is one a header can carry: no control character such as a
/// line break.
fn header_safe(value: &str) -> bool {
    HeaderValue::from_str(value).is_ok()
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
            let joined = self
                .done
                .iter()
                .map(|part| part.token())
                .collect::<Vec<_>>()
                .join(",");
            headers.push((HeaderName::from_static(DONE_HEADER), joined));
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
        // Every answer carries its reason in `error` and its sentence in `message`,
        // with the parts the sentence names in `segments`.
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
        let mut response = (status, axum::Json(body)).into_response();
        for (name, value) in headers {
            match HeaderValue::from_str(&value) {
                Ok(value) => {
                    response.headers_mut().insert(name, value);
                }
                Err(_) => dux_core::logger::warn(&format!(
                    "answer header {name} left out: {value:?} cannot be a header value"
                )),
            }
        }
        response
    }
}

/// 404: what the request names is not there. The sentence reads for a thing
/// that can be removed, for one that never was there, and for what a change
/// was based on that is gone. It points at what exists now only where that can
/// help: an address, the release notes and a log are not something to look for.
pub fn unknown(subject: Subject) -> Answer {
    let (what, check) = match subject {
        Subject::Session => ("That agent is not there; it may have been removed.", true),
        Subject::Project => ("That project is not there; it may have been removed.", true),
        Subject::Tab => ("That tab is not there; it may have been closed.", true),
        Subject::Terminal => ("That terminal is not there; it may have been closed.", true),
        Subject::TerminalRow => (
            "That terminal row is not there; it may have been closed.",
            true,
        ),
        Subject::Operation => (
            "That operation record is not there; it may have been cleared.",
            true,
        ),
        Subject::Macro => ("That macro is not there; it may have been removed.", true),
        Subject::EnvVar => (
            "That environment variable is not there; it may have been removed.",
            true,
        ),
        Subject::PullRequest => (
            "That pull request is not there; it may have been closed.",
            true,
        ),
        Subject::Worktree => (
            "That worktree is not there; it may have been removed.",
            true,
        ),
        Subject::Folder => ("That folder is not there; it may have been removed.", true),
        Subject::File => ("That file is not there; it may have been removed.", true),
        Subject::StartupLog => ("That startup command has no log to show.", false),
        Subject::ReleaseNotes => ("This version of dux has no release notes to show.", false),
        Subject::ServerLog => ("The server has no log to show.", false),
        Subject::Route => ("That address is not one dux answers.", false),
        Subject::List => (
            "The list that change was based on is no longer there.",
            true,
        ),
        Subject::Set => (
            "The set of settings that change was based on is no longer there.",
            true,
        ),
        Subject::ConfigFile => (
            "The config file that change was based on is no longer there.",
            true,
        ),
        Subject::Password => (
            "The password that change was based on is no longer there.",
            true,
        ),
        Subject::Paths => (
            "The paths that change was based on are no longer there.",
            true,
        ),
    };
    let message = if check {
        format!("{what} Check what exists now.")
    } else {
        what.to_string()
    };
    Answer::new(Reason::Unknown, message).subject(subject)
}

/// 503: the request never reached the engine, so nothing changed.
pub fn not_sent() -> Answer {
    Answer::new(Reason::NotSent, not_sent_sentence())
}

/// The sentence of a [`not_sent`].
pub fn not_sent_sentence() -> String {
    format!(
        "dux could not hand the request to its engine, so nothing was changed. {}",
        dux_core::answer::NOT_SENT_ADVICE
    )
}

/// The sentence for a request whose earlier parts were applied but whose next
/// part never reached the engine.
pub fn not_sent_after_saved_sentence() -> String {
    format!(
        "dux could not hand the rest of the request to its engine, so the rest was not changed. {}",
        dux_core::answer::NOT_SENT_ADVICE
    )
}

/// The sentence of a [`no_answer`]: the engine took the request and stopped
/// answering, so nobody can say whether the change was made.
pub const NO_ANSWER_SENTENCE: &str = "dux's engine stopped answering before it said whether the \
                                      change was made, so it may or may not have been. Check \
                                      what is set now before trying again.";

/// 503: the engine took the request and stopped answering.
pub fn no_answer() -> Answer {
    Answer::new(Reason::NoAnswer, NO_ANSWER_SENTENCE)
}

/// The sentence of a [`no_answer_to_question`].
pub const NO_ANSWER_TO_QUESTION_SENTENCE: &str = "dux's engine took the request and stopped \
                                                  answering before it replied. Restart dux, \
                                                  then try again.";

/// 503: the engine took a read, or a question a route asks before it changes
/// anything, and stopped answering.
pub fn no_answer_to_question() -> Answer {
    Answer::new(Reason::NoAnswer, NO_ANSWER_TO_QUESTION_SENTENCE)
}

/// 500: the blocking task that does `what` (a phrase that follows "dux could
/// not", such as "read the file") panicked or was cancelled. The task's own
/// text goes to dux's log, never into the sentence.
pub fn task_failed(what: &str, error: &tokio::task::JoinError) -> Answer {
    dux_core::logger::error(&format!("could not {what}: its task stopped: {error}"));
    Answer::new(
        Reason::Failed,
        format!(
            "dux could not {what} because its background work stopped unexpectedly. Try again; \
             if it keeps happening, dux's log has the details."
        ),
    )
}

/// The answer to a file system failure about a `subject`, while dux was trying
/// to `doing` (a phrase that follows "dux could not", such as "read the file"):
/// missing is 404, already there or the wrong kind of entry is 422, a bad name
/// is 400, and anything else is dux's own failure. The sentence carries the
/// system's reason without its error number.
pub fn from_io(error: &std::io::Error, subject: Subject, doing: &str) -> Answer {
    from_io_at(error, subject, doing, None, None)
}

/// [`from_io`] naming `path` as a chip (and in the log line) when present, and
/// setting `x-dux-field` to `field` when the disk rejected the name (`400 invalid`).
pub fn from_io_at(
    error: &std::io::Error,
    subject: Subject,
    doing: &str,
    path: Option<&str>,
    field: Option<&str>,
) -> Answer {
    use std::io::ErrorKind;
    let target = path.filter(|p| !p.is_empty());
    let why = system_reason(error);
    let build = |reason: Reason, next: &str| match target {
        Some(name) => Answer::prose(
            reason,
            Prose::new()
                .text(format!("dux could not {doing} "))
                .name(name)
                .text(format!(": {why}. {next}")),
        ),
        None => Answer::new(reason, format!("dux could not {doing}: {why}. {next}")),
    };
    match error.kind() {
        ErrorKind::NotFound => build(
            Reason::Unknown,
            "Check that it is still there and try again.",
        )
        .subject(subject),
        ErrorKind::AlreadyExists
        | ErrorKind::IsADirectory
        | ErrorKind::NotADirectory
        | ErrorKind::DirectoryNotEmpty => build(
            Reason::Refused,
            "Choose another name or location, or clear what is in the way, then try again.",
        ),
        ErrorKind::InvalidInput | ErrorKind::InvalidFilename => {
            let mut answer = build(
                Reason::Invalid,
                "Fix the name or the value and send it again.",
            );
            if let Some(field) = field {
                answer = answer.field(field);
            }
            answer
        }
        _ => {
            match target {
                Some(name) => dux_core::logger::error(&format!(
                    "could not {doing} {name}: {error} ({:?})",
                    error.kind()
                )),
                None => dux_core::logger::error(&format!(
                    "could not {doing}: {error} ({:?})",
                    error.kind()
                )),
            }
            build(Reason::Failed, "dux's log has the details.")
        }
    }
}

/// What the system said about a failed operation, without the trailing
/// " (os error N)" that `io::Error` appends, and starting in lower case unless
/// it starts with an acronym.
fn system_reason(error: &std::io::Error) -> String {
    let text = error.to_string();
    let text = match text.rsplit_once(" (os error ") {
        Some((reason, number))
            if number
                .strip_suffix(')')
                .is_some_and(|n| !n.is_empty() && n.chars().all(|c| c.is_ascii_digit())) =>
        {
            reason
        }
        _ => &text,
    };
    let mut chars = text.trim_end_matches('.').chars();
    match chars.next() {
        None => "the system gave no reason".to_string(),
        Some(first) => {
            let rest = chars.as_str();
            let word = text.split(' ').next().unwrap_or_default();
            let acronym = word.chars().count() > 1 && !word.chars().any(char::is_lowercase);
            if acronym {
                text.trim_end_matches('.').to_string()
            } else {
                first.to_lowercase().chain(rest.chars()).collect()
            }
        }
    }
}

/// 202: dux accepted the change, and `record` holds how it stands.
pub fn record(record: &dux_core::operations::OperationView) -> Response {
    record_carrying(record, &serde_json::Map::new())
}

/// [`record`] with the fields of `made` beside the record's own: what the
/// change already did at dispatch, which a client needs before the record ends.
pub fn record_carrying(
    record: &dux_core::operations::OperationView,
    made: &impl serde::Serialize,
) -> Response {
    #[derive(serde::Serialize)]
    struct Carrying<'a, T> {
        #[serde(flatten)]
        record: &'a dux_core::operations::OperationView,
        #[serde(flatten)]
        made: &'a T,
    }
    (
        StatusCode::ACCEPTED,
        [
            (
                header::LOCATION,
                format!("/api/v1/operations/{}", record.id),
            ),
            (HeaderName::from_static(OPERATION_HEADER), record.id.clone()),
        ],
        axum::Json(Carrying { record, made }),
    )
        .into_response()
}

/// The sentence of an [`accepted_without_record`].
pub use dux_core::client::stated::ACCEPTED_WITHOUT_RECORD_SENTENCE;

/// 202 for a change dux accepted whose operation record cannot be found: the
/// change stands, so it is accepted, with no record and no reason, stated as
/// `x-dux-accepted: without-record`, and only
/// [`ACCEPTED_WITHOUT_RECORD_SENTENCE`] in the body.
pub fn accepted_without_record() -> Response {
    (
        StatusCode::ACCEPTED,
        [(
            HeaderName::from_static(ACCEPTED_HEADER),
            HeaderValue::from_static(ACCEPTED_WITHOUT_RECORD),
        )],
        axum::Json(serde_json::json!({ "message": ACCEPTED_WITHOUT_RECORD_SENTENCE })),
    )
        .into_response()
}

/// 416 for a byte range that starts past the end of a file of `len` bytes: HTTP's
/// own answer to a `Range` header, which names the file's length and no dux
/// reason. Only the raw file route reads `Range`.
pub fn range_not_satisfiable(len: u64) -> Response {
    (
        StatusCode::RANGE_NOT_SATISFIABLE,
        [
            (header::CONTENT_RANGE, format!("bytes */{len}")),
            (header::ACCEPT_RANGES, "bytes".to_string()),
        ],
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
            .done([DonePart::Title])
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
    async fn a_driven_answer_uses_the_one_body_shape() {
        let (status, headers, body) = read(
            Answer::prose(
                Reason::Driven,
                Prose::new()
                    .text("This agent is being driven from ")
                    .name("Chrome on Linux")
                    .text("."),
            )
            .done([DonePart::Title]),
        )
        .await;
        assert_eq!(status, StatusCode::LOCKED);
        assert_eq!(header(&headers, REASON_HEADER), Some("driven"));
        assert_eq!(header(&headers, DONE_HEADER), Some("title"));
        let body: serde_json::Value = serde_json::from_slice(&body).expect("the JSON body");
        assert_eq!(body["error"], "driven");
        assert_eq!(
            body["message"],
            "This agent is being driven from Chrome on Linux."
        );
        assert_eq!(
            body["segments"],
            serde_json::json!([
                "This agent is being driven from ",
                { "name": "Chrome on Linux", "quoted": false },
                "."
            ])
        );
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
        assert_eq!(
            body["message"],
            "dux could not hand the request to its engine, so nothing was changed. Restart it, \
             then try again."
        );

        let panicked = tokio::spawn(async { panic!("boom") }).await.unwrap_err();
        let (status, headers, body) = read(task_failed("read the file", &panicked)).await;
        assert_eq!(status, StatusCode::INTERNAL_SERVER_ERROR);
        assert_eq!(header(&headers, REASON_HEADER), Some("failed"));
        let body: serde_json::Value = serde_json::from_slice(&body).unwrap();
        assert_eq!(
            body["message"],
            "dux could not read the file because its background work stopped unexpectedly. Try \
             again; if it keeps happening, dux's log has the details."
        );

        for (kind, status, reason, subject) in [
            (ErrorKind::NotFound, 404, "unknown", Some("file")),
            (ErrorKind::AlreadyExists, 422, "refused", None),
            (ErrorKind::IsADirectory, 422, "refused", None),
            (ErrorKind::NotADirectory, 422, "refused", None),
            (ErrorKind::DirectoryNotEmpty, 422, "refused", None),
            (ErrorKind::InvalidInput, 400, "invalid", None),
            (ErrorKind::InvalidFilename, 400, "invalid", None),
            (ErrorKind::PermissionDenied, 500, "failed", None),
            (ErrorKind::StorageFull, 500, "failed", None),
            (ErrorKind::Other, 500, "failed", None),
        ] {
            let error = std::io::Error::new(kind, "the disk said no");
            let (got, headers, body) = read(from_io(&error, Subject::File, "read the file")).await;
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
    async fn the_sentence_for_what_is_not_there_reads_for_every_subject() {
        let mut said = std::collections::HashSet::new();
        for subject in Subject::ALL {
            let (status, headers, body) = read(unknown(subject)).await;
            assert_eq!(status, StatusCode::NOT_FOUND, "{subject:?}");
            assert_eq!(header(&headers, SUBJECT_HEADER), Some(subject.token()));
            let body: serde_json::Value = serde_json::from_slice(&body).unwrap();
            let message = body["message"].as_str().unwrap();
            assert!(said.insert(message.to_string()), "{subject:?}: {message}");
            assert!(message.ends_with('.'), "{subject:?}: {message}");
            assert!(
                !message.contains("such") && !message.contains("Reload"),
                "{subject:?}: {message}"
            );
        }
        let sentence = |subject| {
            let answer = unknown(subject);
            answer.message
        };
        assert!(sentence(Subject::Paths).contains(" are "), "plural subject");
        assert!(sentence(Subject::ReleaseNotes).contains("no release notes"));
        assert_eq!(
            sentence(Subject::Route),
            "That address is not one dux answers."
        );
        assert_eq!(
            sentence(Subject::ReleaseNotes),
            "This version of dux has no release notes to show."
        );
        assert_eq!(
            sentence(Subject::ServerLog),
            "The server has no log to show."
        );
        assert_eq!(
            sentence(Subject::Tab),
            "That tab is not there; it may have been closed. Check what exists now."
        );
    }

    #[tokio::test]
    async fn a_failed_task_never_shows_its_number_or_panic_text() {
        let panicked = tokio::spawn(async { panic!("boom") }).await.unwrap_err();
        let answer = task_failed("read the file", &panicked);
        assert!(
            answer.message.contains("read the file"),
            "{}",
            answer.message
        );
        for leaked in ["task", "panicked", "boom"] {
            assert!(!answer.message.contains(leaked), "{}", answer.message);
        }
    }

    #[tokio::test]
    async fn a_failed_file_operation_says_what_could_not_be_done_and_what_to_do() {
        let failures = [
            (
                std::io::Error::from_raw_os_error(13),
                500,
                "dux could not write the file: permission denied. dux's log has the details.",
            ),
            (
                std::io::Error::from_raw_os_error(2),
                404,
                "dux could not write the file: no such file or directory. Check that it is still \
                 there and try again.",
            ),
            (
                std::io::Error::new(ErrorKind::InvalidInput, "I/O mix-up"),
                400,
                "dux could not write the file: I/O mix-up. Fix the name or the value and send it \
                 again.",
            ),
        ];
        for (error, status, sentence) in failures {
            let (got, _, body) = read(from_io(&error, Subject::File, "write the file")).await;
            assert_eq!(got.as_u16(), status, "{error}");
            let body: serde_json::Value = serde_json::from_slice(&body).unwrap();
            let message = body["message"].as_str().unwrap();
            assert_eq!(message, sentence);
        }
    }

    #[tokio::test]
    async fn a_failed_operation_of_an_unrecognised_kind_does_not_guess_at_the_cause() {
        for error in [
            std::io::Error::from_raw_os_error(24),
            std::io::Error::new(ErrorKind::TimedOut, "timed out"),
            std::io::Error::new(ErrorKind::UnexpectedEof, "unexpected end of file"),
        ] {
            let (status, _, body) = read(from_io(&error, Subject::File, "read the file")).await;
            assert_eq!(status, StatusCode::INTERNAL_SERVER_ERROR, "{error}");
            let body: serde_json::Value = serde_json::from_slice(&body).unwrap();
            let message = body["message"].as_str().unwrap();
            assert!(
                message.starts_with("dux could not read the file: ")
                    && message.ends_with(". dux's log has the details."),
                "{message}"
            );
            assert!(
                !message.contains("permission") && !message.contains("free space"),
                "{message}"
            );
        }
        let (_, _, body) = read(from_io(
            &std::io::Error::new(ErrorKind::TimedOut, "timed out"),
            Subject::File,
            "read the file",
        ))
        .await;
        let body: serde_json::Value = serde_json::from_slice(&body).unwrap();
        assert_eq!(
            body["message"],
            "dux could not read the file: timed out. dux's log has the details."
        );
    }

    /// The sentence sends a person to dux's log, so the log holds the detail.
    #[test]
    fn a_sentence_that_points_to_the_log_has_its_detail_written_there() {
        let error = std::io::Error::new(ErrorKind::TimedOut, "timed out");
        let (_, lines) =
            dux_core::logger::capture_for_test(|| from_io(&error, Subject::File, "read the file"));
        assert_eq!(
            lines,
            ["ERROR could not read the file: timed out (TimedOut)"]
        );

        let runtime = tokio::runtime::Builder::new_current_thread()
            .build()
            .unwrap();
        let panicked =
            runtime.block_on(async { tokio::spawn(async { panic!("boom") }).await.unwrap_err() });
        let (_, lines) =
            dux_core::logger::capture_for_test(|| task_failed("read the file", &panicked));
        assert_eq!(lines.len(), 1, "{lines:?}");
        assert!(
            lines[0].starts_with("ERROR could not read the file: its task stopped: "),
            "{lines:?}"
        );

        let error = std::io::Error::new(ErrorKind::PermissionDenied, "permission denied");
        let (answer, lines) = dux_core::logger::capture_for_test(|| {
            from_io_at(
                &error,
                Subject::File,
                "save the file",
                Some("locked/new.txt"),
                Some("path"),
            )
        });
        assert_eq!(
            lines,
            ["ERROR could not save the file locked/new.txt: permission denied (PermissionDenied)"]
        );
        assert_eq!(
            answer.message,
            "dux could not save the file locked/new.txt: permission denied. dux's log has the \
             details."
        );
        assert!(
            answer
                .segments
                .as_deref()
                .is_some_and(|segs| segs.iter().any(|s| matches!(
                    s,
                    ProseSegment::Name { name, .. } if name == "locked/new.txt"
                ))),
            "{answer:?}"
        );
    }

    #[test]
    #[should_panic(expected = "cannot be a header value")]
    fn a_field_a_header_cannot_carry_is_caught_when_the_answer_is_built() {
        let _ = Answer::new(Reason::Invalid, "Said.").field("na\nme");
    }

    #[test]
    #[should_panic(expected = "does not serialize")]
    fn a_body_value_that_does_not_serialize_is_caught_when_the_answer_is_built() {
        let unkeyed = std::collections::HashMap::from([((1, 2), 3)]);
        let _ = Answer::new(Reason::Refused, "Said.").data("pairs", unkeyed);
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
            reason: None,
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
