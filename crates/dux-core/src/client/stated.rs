//! What a dux states, for a program to read, about a change it could not
//! wholly make: reply headers every client gets alike, beside the sentence
//! the browser shows as the body.

use std::fmt::Write as _;

use super::transport::Response;
use crate::answer::{REASON_HEADER, Reason, SUBJECT_HEADER, Subject};

/// Names what came of the change, as one of [`Failure::token`]'s values.
pub const FAILURE_HEADER: &str = "x-dux-failure";
/// The request field the failure is about, as the request body names it.
pub const FIELD_HEADER: &str = "x-dux-field";
/// The request fields changed before the failure, comma separated.
pub const DONE_HEADER: &str = "x-dux-done";
/// The request fields after the failure that were never tried, comma separated.
pub const NOT_TRIED_HEADER: &str = "x-dux-not-tried";
/// The operation record that ends with a write still running, read as
/// `GET /api/v1/operations/{id}`.
pub const OPERATION_HEADER: &str = "x-dux-operation";
/// Set to [`ACCEPTED_WITHOUT_RECORD`] on a 202 for a change dux accepted
/// whose operation record it cannot find, so how the change ends is unknown;
/// the body's `message` is [`ACCEPTED_WITHOUT_RECORD_SENTENCE`].
pub const ACCEPTED_HEADER: &str = "x-dux-accepted";
/// The value of [`ACCEPTED_HEADER`].
pub const ACCEPTED_WITHOUT_RECORD: &str = "without-record";
/// The sentence of a change dux accepted whose operation record it cannot find.
pub const ACCEPTED_WITHOUT_RECORD_SENTENCE: &str = "dux accepted the change, but could not find the operation record that follows it, so it \
     cannot say how the change ends. Check what is set now before trying again.";

/// What came of a change a dux could not wholly make.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Failure {
    /// Refused: the field was not changed, for the reason the body gives.
    Refused,
    /// Saved to one of the session database and `config.toml` but not the
    /// other, so it can change when dux next reloads or starts; the body says
    /// which, and [`OPERATION_HEADER`], when present, names its record.
    HalfSaved,
    /// The engine took the request and stopped answering, so nobody knows
    /// whether the field changed.
    NoAnswer,
    /// The request never reached the engine, so the field was not changed.
    NotSent,
    /// Refused because another change is in the way: nothing was changed, and
    /// the same request can succeed shortly; the body says why.
    InTheWay,
    /// Saved to the session database and still being written to `config.toml`;
    /// the record [`OPERATION_HEADER`] names ends with the write.
    StillWriting,
}

impl Failure {
    const ALL: [Failure; 6] = [
        Failure::Refused,
        Failure::HalfSaved,
        Failure::NoAnswer,
        Failure::NotSent,
        Failure::InTheWay,
        Failure::StillWriting,
    ];

    /// The value of [`FAILURE_HEADER`] that names it.
    pub fn token(self) -> &'static str {
        match self {
            Failure::Refused => "refused",
            Failure::HalfSaved => "half-saved",
            Failure::NoAnswer => "no-answer",
            Failure::NotSent => "not-sent",
            Failure::InTheWay => "in-the-way",
            Failure::StillWriting => "still-writing",
        }
    }
}

/// A change a dux could not wholly make, as its reply states it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Stated {
    /// What came of the field the request stopped at.
    pub failure: Failure,
    /// That field, when the route names one.
    pub field: Option<String>,
    /// The fields changed before it.
    pub done: Vec<String>,
    /// The fields after it that were never tried.
    pub not_tried: Vec<String>,
}

impl Stated {
    /// The headers a reply carries it in.
    pub fn headers(&self) -> Vec<(&'static str, String)> {
        let mut headers = vec![(FAILURE_HEADER, self.failure.token().to_string())];
        if let Some(field) = &self.field {
            headers.push((FIELD_HEADER, field.clone()));
        }
        if !self.done.is_empty() {
            headers.push((DONE_HEADER, self.done.join(",")));
        }
        if !self.not_tried.is_empty() {
            headers.push((NOT_TRIED_HEADER, self.not_tried.join(",")));
        }
        headers
    }

    /// What `reply` states, when it states a failure this client knows.
    pub fn read(reply: &Response) -> Option<Self> {
        let token = reply.header(FAILURE_HEADER)?;
        let failure = Failure::ALL
            .into_iter()
            .find(|failure| failure.token() == token)?;
        Some(Self {
            failure,
            field: reply.header(FIELD_HEADER).map(str::to_string),
            done: header_list(reply, DONE_HEADER),
            not_tried: header_list(reply, NOT_TRIED_HEADER),
        })
    }

    /// What a `202` holding the record of a change whose `config.toml` write
    /// still runs states about its fields: the one still being written, those
    /// saved before it and those never tried.
    pub(crate) fn still_writing(reply: &Response) -> Self {
        Self {
            failure: Failure::StillWriting,
            field: reply.header(FIELD_HEADER).map(str::to_string),
            done: header_list(reply, DONE_HEADER),
            not_tried: header_list(reply, NOT_TRIED_HEADER),
        }
    }

    /// What the request saved before the field it stopped at and never tried
    /// after it, as sentences to follow another; empty when neither, or when
    /// `message` already says it.
    pub(crate) fn others_sentence_not_in(&self, message: &str) -> String {
        others_sentence_not_in(message, &self.done, &self.not_tried)
    }

    /// The sentence a command prints for a failure whose body is only the
    /// browser's, built from what the dux stated; `None` when the body is the
    /// dux's own reason and is printed as it is.
    pub(crate) fn sentence(&self, target: &str) -> Option<String> {
        let lost = match self.failure {
            Failure::Refused | Failure::HalfSaved | Failure::InTheWay | Failure::StillWriting => {
                return None;
            }
            Failure::NoAnswer => Lost::NoAnswer,
            Failure::NotSent => Lost::NotSent,
        };
        Some(lost_sentence(
            lost,
            target,
            self.field.as_deref(),
            &self.done,
            &self.not_tried,
        ))
    }
}

/// What a dux states about an answer that is not a 2xx in its reason header
/// ([`REASON_HEADER`]) and the headers beside it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Answered {
    /// Why it did not answer with a 2xx.
    pub reason: Reason,
    /// What kind of thing the reason is about, when it names one.
    pub subject: Option<Subject>,
    /// The request field to blame, when one is.
    pub field: Option<String>,
    /// The request fields or parts applied before the stop.
    pub done: Vec<String>,
    /// The request fields after the stop that were never tried.
    pub not_tried: Vec<String>,
    /// The operation record the answer names.
    pub operation: Option<String>,
    /// How many seconds to wait before sending the same request again.
    pub retry_after: Option<u64>,
}

impl Answered {
    /// What `reply` states, when its reason header names a reason this client knows.
    pub fn read(reply: &Response) -> Option<Self> {
        let reason = Reason::parse(reply.header(REASON_HEADER)?)?;
        Some(Self {
            reason,
            subject: reply.header(SUBJECT_HEADER).and_then(Subject::parse),
            field: reply.header(FIELD_HEADER).map(str::to_string),
            done: header_list(reply, DONE_HEADER),
            not_tried: header_list(reply, NOT_TRIED_HEADER),
            operation: reply.header(OPERATION_HEADER).map(str::to_string),
            retry_after: reply
                .header("retry-after")
                .and_then(|seconds| seconds.trim().parse().ok()),
        })
    }

    /// What the request applied before the stop and never tried after it, as
    /// sentences to follow another; empty when neither, or when `message`
    /// already says it.
    pub(crate) fn others_sentence_not_in(&self, message: &str) -> String {
        others_sentence_not_in(message, &self.done, &self.not_tried)
    }

    /// The sentence a command prints for a request the engine was never handed
    /// or stopped answering about; `None` for every other reason, whose body is
    /// the dux's own sentence.
    pub(crate) fn sentence(&self, target: &str) -> Option<String> {
        let lost = match self.reason {
            Reason::NoAnswer => Lost::NoAnswer,
            Reason::NotSent => Lost::NotSent,
            _ => return None,
        };
        Some(lost_sentence(
            lost,
            target,
            self.field.as_deref(),
            &self.done,
            &self.not_tried,
        ))
    }
}

/// A request the engine did not answer about.
#[derive(Clone, Copy)]
enum Lost {
    /// It took the request and stopped answering.
    NoAnswer,
    /// It was never handed the request.
    NotSent,
}

fn lost_sentence(
    lost: Lost,
    target: &str,
    field: Option<&str>,
    done: &[String],
    not_tried: &[String],
) -> String {
    let field = field.map_or("the change", field_words);
    let mut sentence = match lost {
        Lost::NoAnswer => format!(
            "{target} stopped answering before it said whether {field} was changed, so it may \
             or may not have been."
        ),
        Lost::NotSent => {
            format!(
                "{target} could not hand the request to its engine, so {field} was not changed."
            )
        }
    };
    if let Some(done) = the_fields(done) {
        let _ = write!(sentence, " Already changed before that: {done}.");
    }
    if let Some(not_tried) = the_fields(not_tried) {
        let _ = write!(sentence, " Not attempted: {not_tried}.");
    }
    sentence.push('\n');
    sentence.push_str(match lost {
        Lost::NotSent => crate::answer::NOT_SENT_ADVICE,
        Lost::NoAnswer => "Check what is set now before running the command again.",
    });
    super::workspace::sentence_start(&sentence)
}

/// A comma-separated header's entries, empty when it is absent.
fn header_list(reply: &Response, name: &str) -> Vec<String> {
    reply.header(name).map_or_else(Vec::new, |fields| {
        fields
            .split(',')
            .map(str::trim)
            .filter(|field| !field.is_empty())
            .map(str::to_string)
            .collect()
    })
}

fn others_sentence_not_in(message: &str, done: &[String], not_tried: &[String]) -> String {
    let mut sentence = String::new();
    let saved_said =
        message.contains("Already saved before that:") || message.contains("Already changed before that:");
    if !saved_said
        && let Some(done) = the_fields(done)
    {
        let _ = write!(sentence, " Already saved before that: {done}.");
    }
    if !message.contains("Not attempted:")
        && let Some(not_tried) = the_fields(not_tried)
    {
        let _ = write!(sentence, " Not attempted: {not_tried}.");
    }
    sentence
}

/// The sentence the project settings route answers the browser with for a
/// field the engine stopped answering about.
pub fn project_no_answer_sentence(setting: &str) -> String {
    format!(
        "The server stopped answering before it said whether the {setting} was saved, so it may \
         or may not have been. Reopen Project settings to check what is saved now."
    )
}

/// A request field in words, as a sentence names it.
fn field_words(field: &str) -> &str {
    match field {
        "title" => "the name",
        "provider" => "the provider",
        "auto_reopen" | "auto_reopen_agents" => "the startup auto-reopen setting",
        "startup_command" => "the startup command",
        "env" => "the environment",
        other => other,
    }
}

/// `the a`, `the a and b`, `the a, b and c` in words; `None` for no fields.
fn the_fields(fields: &[String]) -> Option<String> {
    let words: Vec<&str> = fields.iter().map(|field| field_words(field)).collect();
    match words.as_slice() {
        [] => None,
        [one] => Some((*one).to_string()),
        [init @ .., last] => Some(format!("{} and {last}", init.join(", "))),
    }
}
