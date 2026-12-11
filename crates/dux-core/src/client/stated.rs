//! What a dux states, for a program to read, about a change it could not
//! wholly make: reply headers every client gets alike, beside the sentence
//! the browser shows as the body.

use std::fmt::Write as _;

use super::transport::Response;
use crate::answer::{DonePart, REASON_HEADER, Reason, SUBJECT_HEADER, Subject};

/// The request field the failure is about, as the request body names it.
pub const FIELD_HEADER: &str = "x-dux-field";
/// The declared parts ([`DonePart`]) changed before the failure, comma separated.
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

/// The request fields after a stop that were never tried, from [`NOT_TRIED_HEADER`].
pub(crate) fn not_tried(reply: &Response) -> Vec<String> {
    header_list(reply, NOT_TRIED_HEADER)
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
    /// The parts applied before the stop, as sent in [`DONE_HEADER`], keeping
    /// unknown words so a newer server's partial change is never read as none.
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

    /// The declared [`DonePart`] entries in [`Self::done`].
    pub fn done_parts(&self) -> impl Iterator<Item = DonePart> + '_ {
        self.done.iter().filter_map(|token| DonePart::parse(token))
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
    let mut sentence = match (lost, field) {
        (Lost::NoAnswer, Some(field)) => format!(
            "{target} stopped answering before it said whether {} was changed, so it may or may \
             not have been.",
            field_words(field)
        ),
        (Lost::NoAnswer, None) => format!(
            "{target} stopped answering before it said whether the change was made, so it may or \
             may not have been."
        ),
        (Lost::NotSent, Some(field)) => format!(
            "{target} could not hand the request to its engine, so {} was not changed.",
            field_words(field)
        ),
        (Lost::NotSent, None) if !done.is_empty() => {
            format!("{target} could not hand the rest of the request to its engine.")
        }
        (Lost::NotSent, None) => {
            format!("{target} could not hand the request to its engine, so nothing was changed.")
        }
    };
    if let Some(done) = the_done_parts(done) {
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

/// The sentence the project settings route answers the browser with for a
/// field the engine stopped answering about.
pub fn project_no_answer_sentence(setting: &str) -> String {
    format!(
        "The server stopped answering before it said whether the {setting} was saved, so it may \
         or may not have been. Reopen Project settings to check what is saved now."
    )
}

/// A request field in words, as a sentence names it; a field from a newer dux
/// is quoted like a refusal's sentence, and one that cannot be printed stands in
/// as `another field`.
fn field_words(field: &str) -> String {
    match field {
        "title" => "the name".to_string(),
        "provider" => "the provider".to_string(),
        "auto_reopen" | "auto_reopen_agents" => "the startup auto-reopen setting".to_string(),
        "startup_command" => "the startup command".to_string(),
        "env" => "the environment".to_string(),
        other => super::connect::dux_quoted(other).unwrap_or_else(|| "another field".to_string()),
    }
}

/// `the a`, `the a and b`, or `the a, b and c` in words; `None` for no parts.
/// Unknown tokens from a newer server stand in as `another part` / `other parts`.
fn the_done_parts(parts: &[String]) -> Option<String> {
    let mut words: Vec<String> = Vec::new();
    let mut unknown = 0usize;
    for token in parts {
        if let Some(part) = DonePart::parse(token) {
            words.push(part.words().to_string());
        } else {
            unknown += 1;
        }
    }
    match unknown {
        0 => {}
        1 => words.push("another part".to_string()),
        _ => words.push("other parts".to_string()),
    }
    join_words(&words)
}

/// `the a`, `the a and b`, `the a, b and c` in words; `None` for no fields.
fn the_fields(fields: &[String]) -> Option<String> {
    let words: Vec<String> = fields.iter().map(|field| field_words(field)).collect();
    join_words(&words)
}

fn join_words(words: &[String]) -> Option<String> {
    match words {
        [] => None,
        [one] => Some(one.clone()),
        [init @ .., last] => Some(format!("{} and {last}", init.join(", "))),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A field name from a newer dux is quoted as a refusal's sentence is, so a
    /// line break inside it never reaches the sentence; one that cannot be
    /// printed stands in as `another field`.
    #[test]
    fn an_unknown_field_is_quoted_like_a_refusals_sentence() {
        assert_eq!(field_words("provider"), "the provider");
        assert_eq!(field_words("new_field"), "new_field");
        assert_eq!(field_words("new\n\nfield"), "new field");
        assert_eq!(field_words("new\u{2028}field"), "new field");
        assert_eq!(field_words("new\u{1b}field"), "another field");
    }

    /// The field and part lists keep an unknown token from reaching a sentence:
    /// an unknown field is quoted, an unknown part stands in as `another part`.
    #[test]
    fn the_field_and_part_lists_quote_unknown_tokens() {
        assert_eq!(
            the_fields(&["new\nfield".to_string(), "provider".to_string()]),
            Some("new field and the provider".to_string())
        );
        assert_eq!(
            the_done_parts(&["new\npart".to_string(), "title".to_string()]),
            Some("the name and another part".to_string())
        );
    }
}
