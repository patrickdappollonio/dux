//! Changes that finish before the command does. Every change is sent with
//! `?operation=1`, which answers its operation's id at once; the client then
//! reads the record by that id in short waits until it has an outcome.
//!
//! A wait read can end early for reasons that are not an outcome: a dux
//! handing its engine from one servicing core to another answers every
//! waiting read with the record as it stands, and a connection can drop. In
//! both cases the record is read again by the same id, so the change's
//! outcome is never lost. A wait that runs out says the outcome is unknown;
//! it never claims the change stopped.

use std::fmt::Write as _;
use std::path::Path;
use std::time::{Duration, Instant};

use serde::Deserialize;

use super::connect::Client;
use super::transport::{Method, Request};
use super::{CliError, Exit};

/// The longest one read of a record waits for an outcome, which is the
/// longest the API holds one.
pub(crate) const READ_WAIT: Duration = Duration::from_secs(25);

/// How long to pause before reading again after a read got no reply.
const RETRY_PAUSE: Duration = Duration::from_millis(250);

/// Where an operation record stands, as the API spells it.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RecordState {
    /// The work is still running.
    Running,
    /// Everything the change set out to do was done.
    Succeeded,
    /// Nothing the change set out to do was done.
    Failed,
    /// Some of it was done and some was not; the parts say which.
    Partial,
    /// Still running past the point where its outcome reads as unknown.
    Unknown,
}

impl RecordState {
    /// Whether the record has an outcome; `Unknown` has none yet.
    pub fn is_final(self) -> bool {
        !matches!(self, RecordState::Running | RecordState::Unknown)
    }

    fn word(self) -> &'static str {
        match self {
            RecordState::Running => "running",
            RecordState::Succeeded => "succeeded",
            RecordState::Failed => "failed",
            RecordState::Partial => "partial",
            RecordState::Unknown => "unknown",
        }
    }
}

/// One piece of a change and what became of it.
#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
pub struct RecordPart {
    /// Which piece of the change: `worktree` or `branch`.
    pub part: String,
    /// The worktree's path or the branch's name.
    pub subject: String,
    /// What became of it.
    pub outcome: String,
    /// Why, when it was refused or failed.
    #[serde(default)]
    pub reason: Option<String>,
}

/// An operation record as the API answers it.
#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
pub struct OperationRecord {
    /// The record's id.
    pub id: String,
    /// What kind of change it follows, spelled `noun.verb`.
    pub kind: String,
    /// Where it stands.
    pub state: RecordState,
    /// The final's sentence; empty while running.
    #[serde(default)]
    pub message: String,
    /// The ids the change created.
    #[serde(default)]
    pub created: Vec<String>,
    /// The ids the change removed.
    #[serde(default)]
    pub removed: Vec<String>,
    /// What became of each piece of the change.
    #[serde(default)]
    pub parts: Vec<RecordPart>,
    /// Why the change failed, when dux says more than its state does; a
    /// reason this client does not know reads as none.
    #[serde(default, deserialize_with = "reason_token")]
    pub reason: Option<crate::answer::Reason>,
}

/// A record's `reason`, spelled as `x-dux-reason` spells it.
fn reason_token<'de, D: serde::Deserializer<'de>>(
    deserializer: D,
) -> Result<Option<crate::answer::Reason>, D::Error> {
    Ok(Option::<String>::deserialize(deserializer)?
        .as_deref()
        .and_then(crate::answer::Reason::parse))
}

/// A change the dux refused, with the operation it named as in the way, when
/// the refusal named one.
#[derive(Debug)]
pub struct Refused {
    /// The refusal.
    pub error: CliError,
    /// The id of the operation it named as in the way, when it named one.
    pub operation: Option<String>,
    /// Whether the dux refused it because the list it read changed under it.
    pub changed: bool,
    /// The reason the dux stated for the refusal, when it stated one.
    pub reason: Option<crate::answer::Reason>,
    /// Whether the dux accepted the change but cannot say how it ends, because
    /// its operation record cannot be found; the error is then
    /// [`Exit::Unknown`] with the dux's sentence.
    pub accepted: bool,
}

impl From<CliError> for Refused {
    fn from(error: CliError) -> Self {
        Self {
            error,
            operation: None,
            changed: false,
            reason: None,
            accepted: false,
        }
    }
}

/// Whose operation a wait follows.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Whose {
    /// This command's own, whose record must stay known until it ends.
    Own,
    /// Somebody else's, which may finish and be forgotten while it is waited for.
    Other,
}

impl Client {
    /// Send a change as an operation and return its record as the change
    /// answered it: already final when the change finished inside the call.
    ///
    /// # Errors
    ///
    /// Fails when the dux cannot be reached or refuses the change, naming the operation in the way
    /// when there is one.
    pub fn change(
        &self,
        method: Method,
        path: &str,
        body: Option<serde_json::Value>,
    ) -> Result<OperationRecord, CliError> {
        self.try_change(method, path, body, None)
            .map_err(|refused| refused.error)
    }

    /// [`Self::change`], keeping the operation a refusal names, and giving the request
    /// only `timeout` to answer.
    pub(crate) fn try_change(
        &self,
        method: Method,
        path: &str,
        body: Option<serde_json::Value>,
        timeout: Option<Duration>,
    ) -> Result<OperationRecord, Refused> {
        let separator = if path.contains('?') { '&' } else { '?' };
        let reply = self.send(Request {
            method,
            path: format!("{path}{separator}operation=1"),
            body: body.map(|json| json.to_string().into_bytes()),
            bearer: None,
            timeout,
        })?;
        if let Some(unknown) = self.server_error(&reply) {
            return Err(unknown.into());
        }
        if (200..300).contains(&reply.status) && reply.status != 202 {
            return Err(self
                .error(
                    Exit::Unknown,
                    "answered the change without the record it was asked for, so whether it was \
                     made is unknown. Check before running it again.",
                )
                .into());
        }
        if reply.status != 202 {
            let operation = reply
                .header(super::stated::OPERATION_HEADER)
                .map(str::to_string);
            return Err(Refused {
                changed: Client::changed_refusal(&reply),
                error: self.refusal(&reply),
                operation,
                reason: super::stated::Answered::read(&reply).map(|answered| answered.reason),
                accepted: false,
            });
        }
        if reply.header(super::stated::ACCEPTED_HEADER)
            == Some(super::stated::ACCEPTED_WITHOUT_RECORD)
        {
            let message = serde_json::from_slice::<serde_json::Value>(&reply.body)
                .ok()
                .and_then(|json| json.get("message")?.as_str().map(str::to_string));
            // A message from another machine's dux is quoted as a refusal's
            // sentence is; this machine's own is kept as it wrote it.
            let sentence = match message {
                Some(message) if self.remote_name().is_some() => {
                    super::connect::dux_quoted(&message).unwrap_or_else(|| {
                        super::stated::ACCEPTED_WITHOUT_RECORD_SENTENCE.to_string()
                    })
                }
                Some(message) => message,
                None => super::stated::ACCEPTED_WITHOUT_RECORD_SENTENCE.to_string(),
            };
            return Err(Refused {
                accepted: true,
                ..Refused::from(CliError::new(Exit::Unknown, sentence))
            });
        }
        serde_json::from_slice(&reply.body).map_err(|error| {
            self.error(
                Exit::Unknown,
                format!(
                    "took the change, so it may be running, but its answer could not be read: \
                     {error}. Check before running it again."
                ),
            )
            .into()
        })
    }

    /// The unknown outcome a reply to a change means when the dux stated nothing about
    /// it and its status is a server error, the dux's own or a proxy's in front of it,
    /// which does not prove nothing changed. A 503 is a dux not taking requests yet.
    pub(crate) fn server_error(&self, reply: &super::transport::Response) -> Option<CliError> {
        if super::stated::Answered::read(reply).is_some()
            || !matches!(reply.status, 500 | 502 | 504)
        {
            return None;
        }
        let opening = super::connect::append_said(
            format!(
                "{} answered the change with server error {}, so whether the change was made is \
                 unknown.",
                self.subject(),
                reply.status,
            ),
            reply,
        );
        Some(CliError::new(
            Exit::Unknown,
            format!("{opening} Check before running it again."),
        ))
    }

    /// The unknown outcome for a change that answered with a reasonless 500/502/504
    /// server error or a 2xx status other than the one this change expects.
    pub(crate) fn unexpected_change_reply(
        &self,
        reply: &super::transport::Response,
    ) -> Option<CliError> {
        if let Some(err) = self.server_error(reply) {
            return Some(err);
        }
        if (200..300).contains(&reply.status) {
            return Some(self.error(
                Exit::Unknown,
                format!(
                    "answered the change with HTTP status {}, which is not the answer this \
                     change gets, so whether it was made is unknown.\nCheck before running it \
                     again.",
                    reply.status
                ),
            ));
        }
        None
    }

    /// The record `id` as it stands, without waiting.
    ///
    /// # Errors
    ///
    /// Fails when the dux cannot be reached, holds no record `id`, or refuses.
    pub fn operation(&self, id: &str) -> Result<OperationRecord, CliError> {
        let reply = self.send(Request::get(operation_path(id, 0)))?;
        if reply.status == 200 {
            return self.parse(&reply);
        }
        if is_unknown_operation(&reply) {
            return Err(self.error(
                Exit::Failed,
                format!(
                    "knows no operation {id}; a finished one is kept for \
                     [server] operation_retention_seconds, and none survive a restart. Check the \
                     current state directly if you need to know whether it finished."
                ),
            ));
        }
        Err(self.refusal(&reply))
    }

    /// Read `record` again by its id until it has an outcome or `timeout` passes, retrying a read
    /// that drops or meets a server error; an outcome that arrived is reported, however late.
    ///
    /// # Errors
    ///
    /// [`Exit::Unknown`], naming the id, when `timeout` runs out first.
    pub fn wait(
        &self,
        record: OperationRecord,
        timeout: Duration,
    ) -> Result<OperationRecord, CliError> {
        self.wait_loop(record, Instant::now(), deadline_after(timeout), Whose::Own)
    }

    /// Wait for somebody else's operation `id` until `deadline`, as [`Self::wait`] does, except
    /// that an id the dux no longer knows counts as an outcome: it finished and was forgotten.
    pub(crate) fn wait_for_other(&self, id: &str, deadline: Instant) -> Result<(), CliError> {
        let stand_in = OperationRecord {
            id: id.to_string(),
            kind: String::new(),
            state: RecordState::Running,
            message: String::new(),
            created: Vec::new(),
            removed: Vec::new(),
            parts: Vec::new(),
            reason: None,
        };
        self.wait_loop(stand_in, Instant::now(), deadline, Whose::Other)
            .map(|_| ())
    }

    fn wait_loop(
        &self,
        record: OperationRecord,
        started: Instant,
        deadline: Instant,
        whose: Whose,
    ) -> Result<OperationRecord, CliError> {
        let other = whose == Whose::Other;
        let mut record = record;
        loop {
            if record.state.is_final() {
                return Ok(record);
            }
            let left = deadline.saturating_duration_since(Instant::now());
            if left.is_zero() {
                return Err(unknown_after(&record.id, started.elapsed()));
            }
            // The dux answers a wait at its end, so it is asked to end a
            // second before the time left, to leave the answer room to arrive.
            let wait = left
                .saturating_sub(Duration::from_secs(1))
                .min(READ_WAIT)
                .as_secs();
            let read = Request {
                timeout: Some(left),
                ..Request::get(operation_path(&record.id, wait))
            };
            match self.try_send(read) {
                Ok(reply) if reply.status == 200 => {
                    record = serde_json::from_slice(&reply.body)
                        .map_err(|error| unreadable(&record.id, &error))?;
                    if wait == 0 && !record.state.is_final() {
                        std::thread::sleep(RETRY_PAUSE.min(left));
                    }
                }
                Ok(reply) if other && is_unknown_operation(&reply) => return Ok(record),
                Ok(reply) if should_retry_wait(&reply) => {
                    std::thread::sleep(RETRY_PAUSE.min(left));
                }
                Ok(reply) if is_unknown_operation(&reply) => {
                    return Err(self.error(
                        Exit::Unknown,
                        format!(
                            "no longer knows operation {}, so how it ended is unknown; it may \
                             have restarted. Check before running the command again.",
                            record.id
                        ),
                    ));
                }
                Ok(reply) if other => return Err(self.refusal(&reply)),
                Ok(reply) => return Err(read_refused(&record.id, self.refusal(&reply))),
                Err(
                    error @ (super::transport::TransportError::Refused(_)
                    | super::transport::TransportError::NotOwner(_)),
                ) => {
                    return Err(self.no_reply(Method::Get, &error));
                }
                Err(_) => std::thread::sleep(
                    RETRY_PAUSE.min(deadline.saturating_duration_since(Instant::now())),
                ),
            }
        }
    }
}

/// Whether `reply` names an operation record that is not there.
fn is_unknown_operation(reply: &super::transport::Response) -> bool {
    super::stated::Answered::read(reply).is_some_and(|answered| {
        answered.reason == crate::answer::Reason::Unknown
            && answered.subject == Some(crate::answer::Subject::Operation)
    })
}

/// Whether a wait read should retry: `not-sent`, `no-answer`, or a reasonless 5xx.
fn should_retry_wait(reply: &super::transport::Response) -> bool {
    match super::stated::Answered::read(reply) {
        Some(answered) => matches!(
            answered.reason,
            crate::answer::Reason::NotSent | crate::answer::Reason::NoAnswer
        ),
        None => reply.status >= 500,
    }
}

/// What a path segment escapes: everything but the URL's unreserved marks.
const SEGMENT: &percent_encoding::AsciiSet = &percent_encoding::NON_ALPHANUMERIC
    .remove(b'-')
    .remove(b'_')
    .remove(b'.')
    .remove(b'~');

/// `text` escaped to stand as one segment of a request path.
pub(super) fn segment(text: &str) -> String {
    percent_encoding::utf8_percent_encode(text, SEGMENT).to_string()
}

fn operation_path(id: &str, wait_seconds: u64) -> String {
    let id = segment(id);
    if wait_seconds == 0 {
        format!("/api/v1/operations/{id}")
    } else {
        format!("/api/v1/operations/{id}?wait_seconds={wait_seconds}")
    }
}

/// A wait that ran out after `waited`.
fn unknown_after(id: &str, waited: Duration) -> CliError {
    let seconds = waited.as_secs();
    let unit = if seconds == 1 { "second" } else { "seconds" };
    CliError::new(
        Exit::Unknown,
        format!(
            "Operation {id} was still running after {seconds} {unit}, so its outcome is unknown; \
             it has not been stopped. Look it up with dux operations show {id}."
        ),
    )
}

/// A read of operation `id` whose answer could not be read as a record: the
/// change itself may have ended either way.
fn unreadable(id: &str, error: &serde_json::Error) -> CliError {
    CliError::new(
        Exit::Unknown,
        format!(
            "Operation {id} could not be read ({error}), so how it ended is unknown. Look it \
             up with dux operations show {id}."
        ),
    )
}

/// A read of operation `id` that was refused. The refusal is about the read,
/// not the change, so a refusal that would end as failed ends as unknown.
fn read_refused(id: &str, refusal: CliError) -> CliError {
    if refusal.exit != Exit::Failed {
        return refusal;
    }
    CliError::new(
        Exit::Unknown,
        format!(
            "{}\nReading operation {id} was refused, so how it ended is unknown. Look it up \
             with dux operations show {id}.",
            refusal.message
        ),
    )
}

/// A record read without waiting that has no outcome yet.
fn still_running(id: &str) -> CliError {
    CliError::new(
        Exit::Unknown,
        format!(
            "Operation {id} is still running, so its outcome is not known yet. Look it up again \
             with dux operations show {id}."
        ),
    )
}

/// The longest any wait lasts: a day.
pub(crate) const MAX_WAIT_TIMEOUT: Duration = Duration::from_hours(24);

/// How long a change waits: `--wait-timeout` when given, else `[cli] wait_timeout_seconds` from
/// this machine's config file (its default when unreadable), never over [`MAX_WAIT_TIMEOUT`].
pub fn wait_timeout(flag: Option<u64>, config_path: &Path) -> Duration {
    let seconds = flag.unwrap_or_else(|| {
        crate::config::load_config_file(config_path)
            .map_or(crate::config::DEFAULT_CLI_WAIT_TIMEOUT_SECONDS, |config| {
                config.cli.wait_timeout_seconds
            })
    });
    Duration::from_secs(seconds).min(MAX_WAIT_TIMEOUT)
}

/// The moment a wait of `timeout` from now ends, a wait past
/// [`MAX_WAIT_TIMEOUT`] ending there.
pub(crate) fn deadline_after(timeout: Duration) -> Instant {
    Instant::now() + timeout.min(MAX_WAIT_TIMEOUT)
}

/// A finished record as the command ends on it: its sentence on success, or
/// the error a failed or partly done change exits with.
///
/// # Errors
///
/// Fails when the change failed or was partly done, or is still running.
pub fn outcome(record: &OperationRecord) -> Result<String, CliError> {
    match record.state {
        RecordState::Succeeded => Ok(record.message.clone()),
        RecordState::Failed | RecordState::Partial => {
            Err(CliError::new(Exit::Failed, describe(record)))
        }
        RecordState::Running | RecordState::Unknown => Err(still_running(&record.id)),
    }
}

/// The exit code a record calls for; `None` when it succeeded.
pub fn exit_of(record: &OperationRecord) -> Option<Exit> {
    match record.state {
        RecordState::Succeeded => None,
        RecordState::Failed | RecordState::Partial => Some(Exit::Failed),
        RecordState::Running | RecordState::Unknown => Some(Exit::Unknown),
    }
}

/// A record as `dux operations show` prints it, one fact per line.
pub fn describe(record: &OperationRecord) -> String {
    let mut lines = vec![
        format!("id:       {}", record.id),
        format!("kind:     {}", record.kind),
        format!("state:    {}", record.state.word()),
    ];
    if !record.message.is_empty() {
        lines.push(format!("message:  {}", record.message));
    }
    if !record.created.is_empty() {
        lines.push(format!("created:  {}", record.created.join(", ")));
    }
    if !record.removed.is_empty() {
        lines.push(format!("removed:  {}", record.removed.join(", ")));
    }
    lines.extend(record.parts.iter().map(part_line));
    lines.join("\n")
}

/// One piece of a change and what became of it, as one line:
/// `branch: web refused (not merged)`.
pub(crate) fn part_line(part: &RecordPart) -> String {
    let mut line = format!("{}: {} {}", part.part, part.subject, part.outcome);
    if let Some(reason) = &part.reason {
        let _ = write!(line, " ({reason})");
    }
    line
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::client::connect::{Target, connect};
    use crate::client::test_server::{BUILD, FakeDux, Reply, private_dir};
    use std::sync::Arc;
    use std::sync::atomic::{AtomicUsize, Ordering};

    const RUNNING: &str = r#"{"id":"op-7","kind":"agent.delete","state":"running","message":"","created":[],"removed":["a1"],"parts":[]}"#;
    const DONE: &str = r#"{"id":"op-7","kind":"agent.delete","state":"partial","message":"Deleted agent web; its branch was kept.","created":[],"removed":["a1"],"parts":[{"part":"worktree","subject":"/w/web","outcome":"removed"},{"part":"branch","subject":"web","outcome":"refused","reason":"not merged"}]}"#;

    /// A local stand-in dux whose operation reads go through `reads`.
    fn local(
        dir: &Path,
        reads: impl Fn(usize, &str) -> Reply + Send + Sync + 'static,
    ) -> (FakeDux, crate::lockfile::SingleInstanceLock, Client) {
        let socket = dir.join("dux.sock");
        let count = Arc::new(AtomicUsize::new(0));
        let fake = FakeDux::unix(&socket, move |seen| {
            if seen.path == "/api/v1/build" {
                return Reply::json(200, BUILD);
            }
            if seen.path.starts_with("/api/v1/operations/") {
                return reads(count.fetch_add(1, Ordering::SeqCst), &seen.path);
            }
            if seen.path.ends_with("operation=1") {
                return Reply::json(202, RUNNING);
            }
            Reply::json(404, "{}")
        });
        let lock_path = dir.join("dux.lock");
        let lock = crate::lockfile::SingleInstanceLock::acquire(&lock_path).unwrap();
        std::fs::write(
            &lock_path,
            format!(
                "{}\ncontrol-socket={}\n",
                std::process::id(),
                socket.display()
            ),
        )
        .unwrap();
        let client = connect(&Target::Local, &lock_path).unwrap();
        (fake, lock, client)
    }

    #[test]
    fn a_read_cut_short_or_dropped_is_read_again_by_the_same_id_until_it_ends() {
        let dir = private_dir();
        // Read 0 ends early with the record still running (a hand-over),
        // read 1 drops the connection, read 2 has the outcome.
        let (fake, _lock, client) = local(dir.path(), |n, _| match n {
            0 => Reply::json(200, RUNNING),
            1 => Reply::Close,
            _ => Reply::json(200, DONE),
        });
        let started = client
            .change(
                Method::Delete,
                "/api/v1/sessions/a1?delete_worktree=true",
                None,
            )
            .unwrap();
        assert_eq!(started.state, RecordState::Running);
        // However long the wait is allowed, it reads until the outcome.
        let finished = client.wait(started, Duration::MAX).unwrap();
        assert_eq!(finished.state, RecordState::Partial);
        let reads: Vec<String> = fake
            .seen()
            .into_iter()
            .filter(|s| s.path.starts_with("/api/v1/operations/"))
            .map(|s| s.path)
            .collect();
        assert_eq!(reads.len(), 3);
        assert!(
            reads
                .iter()
                .all(|p| p.starts_with("/api/v1/operations/op-7?wait_seconds=")),
            "{reads:?}"
        );
        let change = fake
            .seen()
            .into_iter()
            .find(|s| s.method == "DELETE")
            .unwrap();
        assert_eq!(
            change.path,
            "/api/v1/sessions/a1?delete_worktree=true&operation=1"
        );

        let ended = outcome(&finished).unwrap_err();
        assert_eq!(ended.exit, Exit::Failed);
        assert!(
            ended
                .message
                .contains("Deleted agent web; its branch was kept.")
        );
        assert!(
            ended.message.contains("branch: web refused (not merged)"),
            "{}",
            ended.message
        );
    }

    #[test]
    fn a_server_error_while_waiting_on_an_own_change_is_read_again() {
        let dir = private_dir();
        let (_fake, _lock, client) = local(dir.path(), |n, _| match n {
            0 => Reply::json(502, r#"{"error":"bad gateway"}"#),
            _ => Reply::json(200, DONE),
        });
        let started = client
            .change(Method::Post, "/api/v1/sessions/a1/kill", None)
            .unwrap();
        let finished = client.wait(started, Duration::from_secs(10)).unwrap();
        assert_eq!(finished.state, RecordState::Partial);
    }

    #[test]
    fn an_unreadable_record_while_waiting_is_unknown_not_failed() {
        let dir = private_dir();
        let (_fake, _lock, client) = local(dir.path(), |_, _| Reply::json(200, "not json"));
        let started = client
            .change(Method::Post, "/api/v1/sessions/a1/kill", None)
            .unwrap();
        let error = client.wait(started, Duration::from_secs(10)).unwrap_err();
        assert_eq!(error.exit, Exit::Unknown, "{}", error.message);
        assert!(
            error.message.contains("dux operations show op-7"),
            "{}",
            error.message
        );
    }

    /// The four sentences about a wait that could not follow a change to its
    /// end: each opens with a capital, closes with a full stop, and names the
    /// command that looks the operation up without quoting it.
    #[test]
    fn the_sentences_about_a_wait_that_could_not_follow_a_change_read_as_sentences() {
        let unreadable_answer =
            serde_json::from_slice::<serde_json::Value>(b"x").expect_err("not json");
        let cases = [
            (
                "the wait ran out",
                unknown_after("op-7", Duration::from_secs(2)),
                "Operation op-7 was still running after 2 seconds, so its outcome is unknown; it \
                 has not been stopped. Look it up with dux operations show op-7.",
            ),
            (
                "the record could not be read",
                unreadable("op-7", &unreadable_answer),
                "Operation op-7 could not be read (expected value at line 1 column 1), so how it \
                 ended is unknown. Look it up with dux operations show op-7.",
            ),
            (
                "the read was refused",
                read_refused(
                    "op-7",
                    CliError::new(
                        Exit::Failed,
                        "This machine's dux refused to read the record.".to_string(),
                    ),
                ),
                "This machine's dux refused to read the record.\nReading operation op-7 was \
                 refused, so how it ended is unknown. Look it up with dux operations show op-7.",
            ),
            (
                "the record has no outcome yet",
                still_running("op-7"),
                "Operation op-7 is still running, so its outcome is not known yet. Look it up \
                 again with dux operations show op-7.",
            ),
        ];
        for (what, error, sentence) in cases {
            assert_eq!(error.exit, Exit::Unknown, "{what}");
            assert_eq!(error.message, sentence, "{what}");
            assert!(
                !error.message.contains("\"dux operations show"),
                "the command is named bare: {what}"
            );

            assert!(!error.message.contains("then try again"), "{what}");
            assert!(!error.message.contains(".,"), "{what}");
        }
    }

    #[test]
    fn a_change_whose_reply_never_arrives_is_unknown_and_a_read_is_not_running() {
        let dir = private_dir();
        let socket = dir.path().join("dux.sock");
        let _fake = FakeDux::unix(&socket, |seen| match seen.path.as_str() {
            "/api/v1/build" => Reply::json(200, BUILD),
            "/api/v1/sessions/a2/kill?operation=1" => {
                Reply::json(504, r#"{"error":"gateway timeout"}"#)
            }
            "/api/v1/sessions/a3/kill?operation=1" => {
                Reply::json(500, r#"{"error":"internal","message":"the engine failed"}"#)
            }
            // Every other request is read whole, then the connection closes unanswered.
            _ => Reply::Close,
        });
        let lock_path = dir.path().join("dux.lock");
        let _lock = crate::lockfile::SingleInstanceLock::acquire(&lock_path).unwrap();
        std::fs::write(
            &lock_path,
            format!(
                "{}\ncontrol-socket={}\n",
                std::process::id(),
                socket.display()
            ),
        )
        .unwrap();
        let client = connect(&Target::Local, &lock_path).unwrap();
        let error = client
            .change(Method::Post, "/api/v1/sessions/a1/kill", None)
            .unwrap_err();
        assert_eq!(error.exit, Exit::Unknown, "{}", error.message);
        let error = client
            .change(Method::Post, "/api/v1/sessions/a2/kill", None)
            .unwrap_err();
        assert_eq!(error.exit, Exit::Unknown, "{}", error.message);
        let error = client
            .change(Method::Post, "/api/v1/sessions/a3/kill", None)
            .unwrap_err();
        assert_eq!(error.exit, Exit::Unknown, "{}", error.message);
        assert!(
            error.message.contains("the engine failed"),
            "{}",
            error.message
        );
        let error = client.operation("op-7").unwrap_err();
        assert_eq!(error.exit, Exit::NotRunning, "{}", error.message);
    }

    /// The answer is known by its header alone: a 202 whose body is the same
    /// without the header is a reply that could not be read. dux's sentence
    /// here differs from the fallback said for an answer that carries none.
    #[test]
    fn a_change_accepted_without_its_record_is_unknown_in_duxs_own_sentence() {
        use crate::client::stated::{
            ACCEPTED_HEADER, ACCEPTED_WITHOUT_RECORD, ACCEPTED_WITHOUT_RECORD_SENTENCE,
        };
        const SAID: &str = "This dux accepted the macro and lost its record.";
        assert_ne!(SAID, ACCEPTED_WITHOUT_RECORD_SENTENCE);
        let dir = private_dir();
        let socket = dir.path().join("dux.sock");
        let body = serde_json::json!({ "message": SAID }).to_string();
        let _fake = FakeDux::unix(&socket, move |seen| match seen.path.as_str() {
            "/api/v1/build" => Reply::json(200, BUILD),
            "/api/v1/macros/late?operation=1" => Reply::with_headers(
                202,
                &[(ACCEPTED_HEADER, ACCEPTED_WITHOUT_RECORD.to_string())],
                &body,
            ),
            "/api/v1/macros/silent?operation=1" => Reply::with_headers(
                202,
                &[(ACCEPTED_HEADER, ACCEPTED_WITHOUT_RECORD.to_string())],
                "{}",
            ),
            _ => Reply::json(202, &body),
        });
        let lock_path = dir.path().join("dux.lock");
        let _lock = crate::lockfile::SingleInstanceLock::acquire(&lock_path).unwrap();
        std::fs::write(
            &lock_path,
            format!(
                "{}\ncontrol-socket={}\n",
                std::process::id(),
                socket.display()
            ),
        )
        .unwrap();
        let client = connect(&Target::Local, &lock_path).unwrap();
        let error = client
            .change(Method::Put, "/api/v1/macros/late", None)
            .unwrap_err();
        assert_eq!(error.exit, Exit::Unknown, "{}", error.message);
        assert_eq!(error.message, SAID);

        let silent = client
            .change(Method::Put, "/api/v1/macros/silent", None)
            .unwrap_err();
        assert_eq!(silent.exit, Exit::Unknown, "{}", silent.message);
        assert_eq!(silent.message, ACCEPTED_WITHOUT_RECORD_SENTENCE);

        let unmarked = client
            .change(Method::Put, "/api/v1/macros/other", None)
            .unwrap_err();
        assert_eq!(unmarked.exit, Exit::Unknown, "{}", unmarked.message);
        assert!(
            unmarked.message.contains("its answer could not be read"),
            "{}",
            unmarked.message
        );
    }

    /// The message of a reply that was accepted without a record is quoted as a
    /// refusal's sentence is when it came from another machine's dux: one plain
    /// line, with any run of line breaks folded into one space.
    #[test]
    fn a_change_accepted_without_its_record_quotes_a_foreign_message() {
        use crate::client::stated::{
            ACCEPTED_HEADER, ACCEPTED_WITHOUT_RECORD, ACCEPTED_WITHOUT_RECORD_SENTENCE,
        };
        let dir = private_dir();
        let socket = dir.path().join("dux.sock");
        let body = serde_json::json!({ "message": "one\n\n\ntwo\u{2028}three" }).to_string();
        let _fake = FakeDux::unix(&socket, move |seen| match seen.path.as_str() {
            "/api/v1/build" => Reply::json(200, BUILD),
            "/api/v1/macros/odd?operation=1" => Reply::with_headers(
                202,
                &[(ACCEPTED_HEADER, ACCEPTED_WITHOUT_RECORD.to_string())],
                &body,
            ),
            _ => Reply::json(404, r#"{"error":"unknown"}"#),
        });
        let lock_path = dir.path().join("dux.lock");
        let _lock = crate::lockfile::SingleInstanceLock::acquire(&lock_path).unwrap();
        std::fs::write(
            &lock_path,
            format!(
                "{}\ncontrol-socket={}\n",
                std::process::id(),
                socket.display()
            ),
        )
        .unwrap();
        let client = connect(&Target::Local, &lock_path)
            .unwrap()
            .wording_as_remote();
        let error = client
            .change(Method::Put, "/api/v1/macros/odd", None)
            .unwrap_err();
        assert_eq!(error.exit, Exit::Unknown, "{}", error.message);
        assert_ne!(error.message, ACCEPTED_WITHOUT_RECORD_SENTENCE);
        assert_eq!(error.message, "one two three");
    }

    #[test]
    fn a_change_whose_answer_cannot_be_read_is_told_once_with_one_instruction() {
        let dir = private_dir();
        let socket = dir.path().join("dux.sock");
        let _fake = FakeDux::unix(&socket, |seen| match seen.path.as_str() {
            "/api/v1/build" => Reply::json(200, BUILD),
            _ => Reply::json(202, "x"),
        });
        let lock_path = dir.path().join("dux.lock");
        let _lock = crate::lockfile::SingleInstanceLock::acquire(&lock_path).unwrap();
        std::fs::write(
            &lock_path,
            format!(
                "{}\ncontrol-socket={}\n",
                std::process::id(),
                socket.display()
            ),
        )
        .unwrap();
        let client = connect(&Target::Local, &lock_path).unwrap();
        let error = client
            .change(Method::Post, "/api/v1/sessions/a1/kill", None)
            .unwrap_err();
        assert_eq!(error.exit, Exit::Unknown, "{}", error.message);
        assert_eq!(
            error.message,
            "This machine's dux took the change, so it may be running, but its answer could not \
             be read: expected value at line 1 column 1. Check before running it again."
        );
    }

    #[test]
    fn a_wait_that_runs_out_is_unknown_and_names_the_id() {
        let dir = private_dir();
        // The first read is never answered: the wait still ends on time.
        let (_fake, _lock, client) = local(dir.path(), |n, _| match n {
            0 => Reply::Hang(Duration::from_secs(10)),
            _ => Reply::json(200, RUNNING),
        });
        let started = client
            .change(Method::Post, "/api/v1/sessions/a1/kill", None)
            .unwrap();
        let began = Instant::now();
        let error = client.wait(started, Duration::from_secs(2)).unwrap_err();
        assert!(
            began.elapsed() < Duration::from_secs(4),
            "every read is bounded by the time left: {:?}",
            began.elapsed()
        );
        assert_eq!(error.exit, Exit::Unknown);
        assert!(
            error.message.contains("after 2 seconds"),
            "{}",
            error.message
        );
        assert!(
            error.message.contains("dux operations show op-7"),
            "{}",
            error.message
        );
        assert!(
            error.message.contains("has not been stopped"),
            "{}",
            error.message
        );
    }

    #[test]
    fn a_change_the_dux_refuses_exits_with_its_sentence() {
        let dir = private_dir();
        let socket = dir.path().join("dux.sock");
        let _fake = FakeDux::unix(&socket, |seen| match seen.path.as_str() {
            "/api/v1/build" => Reply::json(200, BUILD),
            "/api/v1/sessions/a3/reconnect?operation=1" => Reply::with_headers(
                423,
                &[(crate::answer::REASON_HEADER, "driven".to_string())],
                "This agent is being driven from Firefox on Linux right now.",
            ),
            "/api/v1/sessions/a2?operation=1" => Reply::with_headers(
                409,
                &[(crate::answer::REASON_HEADER, "attached".to_string())],
                r#"{"error":"attached","blockers":[{"surface":"browser","device":null,"address":"192.168.1.5","verified":true,"driving":true,"target":{"kind":"tab","id":"t9","agent":"a2"}}]}"#,
            ),
            "/api/v1/sessions/a4/kill?operation=1" => Reply::with_headers(
                500,
                &[(crate::answer::REASON_HEADER, "failed".to_string())],
                "The disk is full.",
            ),
            "/api/v1/sessions/a5/kill?operation=1" => Reply::with_headers(
                409,
                &[
                    (crate::answer::REASON_HEADER, "in-the-way".to_string()),
                    (crate::client::stated::OPERATION_HEADER, "op-3".to_string()),
                ],
                "Another change is still running here.",
            ),
            _ => Reply::with_headers(
                409,
                &[(crate::answer::REASON_HEADER, "in-the-way".to_string())],
                r#"{"error":"in-the-way","message":"op-1 is still deleting web"}"#,
            ),
        });
        let lock_path = dir.path().join("dux.lock");
        let _lock = crate::lockfile::SingleInstanceLock::acquire(&lock_path).unwrap();
        std::fs::write(
            &lock_path,
            format!(
                "{}\ncontrol-socket={}\n",
                std::process::id(),
                socket.display()
            ),
        )
        .unwrap();
        let client = connect(&Target::Local, &lock_path).unwrap();
        let error = client
            .change(Method::Delete, "/api/v1/sessions/a1", None)
            .unwrap_err();
        assert_eq!(error.exit, Exit::Refused);
        assert_eq!(error.message, "op-1 is still deleting web");

        // dux's own failure, stated as such, is a failure, not an unknown outcome.
        let error = client
            .change(Method::Post, "/api/v1/sessions/a4/kill", None)
            .unwrap_err();
        assert_eq!(
            (error.exit, error.message.as_str()),
            (Exit::Failed, "The disk is full.")
        );
        // The operation in the way is read from its header.
        let refused = client
            .try_change(Method::Post, "/api/v1/sessions/a5/kill", None, None)
            .unwrap_err();
        assert_eq!(
            (refused.error.exit, refused.operation.as_deref()),
            (Exit::Refused, Some("op-3"))
        );

        // Somebody attached: who, and how to go ahead over them.
        let error = client
            .change(Method::Delete, "/api/v1/sessions/a2", None)
            .unwrap_err();
        assert_eq!(error.exit, Exit::Refused);
        assert!(
            error
                .message
                .contains("a browser at 192.168.1.5, typing in tab t9"),
            "{}",
            error.message
        );
        assert!(
            error.message.contains("--dangerously-ignore-connected"),
            "{}",
            error.message
        );
        assert!(!error.message.contains('{'), "{}", error.message);

        // Another device drives it: the dux's sentence, and how to go ahead anyway.
        let error = client
            .change(Method::Post, "/api/v1/sessions/a3/reconnect", None)
            .unwrap_err();
        assert_eq!(error.exit, Exit::Refused);
        assert!(
            error.message.contains("driven from Firefox on Linux"),
            "{}",
            error.message
        );
        assert!(
            error.message.contains("--dangerously-ignore-connected"),
            "{}",
            error.message
        );
    }

    #[test]
    fn a_record_is_shown_with_its_parts_and_an_unknown_id_fails() {
        let dir = private_dir();
        let (_fake, _lock, client) = local(dir.path(), |_, path| {
            if path.contains("op-7") {
                Reply::json(200, DONE)
            } else {
                Reply::with_headers(
                    404,
                    &[
                        (crate::answer::REASON_HEADER, "unknown".to_string()),
                        (crate::answer::SUBJECT_HEADER, "operation".to_string()),
                    ],
                    r#"{"error":"unknown_operation"}"#,
                )
            }
        });
        let shown = describe(&client.operation("op-7").unwrap());
        assert!(shown.contains("op-7"), "{shown}");
        assert!(shown.contains("partial"), "{shown}");
        assert!(shown.contains("worktree: /w/web removed"), "{shown}");
        assert_eq!(
            exit_of(&client.operation("op-7").unwrap()),
            Some(Exit::Failed)
        );
        let running: OperationRecord = serde_json::from_str(RUNNING).unwrap();
        assert_eq!(exit_of(&running), Some(Exit::Unknown));
        let still = outcome(&running).unwrap_err();
        assert_eq!(still.exit, Exit::Unknown);
        assert!(!still.message.contains("0 seconds"), "{}", still.message);
        assert!(still.message.contains("still running"), "{}", still.message);
        let missing = client.operation("op-9").unwrap_err();
        assert_eq!(missing.exit, Exit::Failed);
        assert!(missing.message.contains("op-9"));
    }

    #[test]
    fn the_wait_timeout_comes_from_the_flag_else_the_config_file() {
        let dir = private_dir();
        let config = dir.path().join("config.toml");
        assert_eq!(wait_timeout(Some(5), &config), Duration::from_secs(5));
        assert_eq!(wait_timeout(None, &config), Duration::from_secs(600));
        std::fs::write(&config, "[cli]\nwait_timeout_seconds = 42\n").unwrap();
        assert_eq!(wait_timeout(None, &config), Duration::from_secs(42));
        // At most a day, from the flag or the file.
        assert_eq!(
            wait_timeout(Some(u64::MAX), &config),
            Duration::from_hours(24)
        );
        std::fs::write(&config, "[cli]\nwait_timeout_seconds = 99999999999\n").unwrap();
        assert_eq!(wait_timeout(None, &config), Duration::from_hours(24));
        // A file that cannot be read waits the usual 10 minutes rather than
        // failing the change.
        std::fs::write(&config, "[cli\n").unwrap();
        assert_eq!(wait_timeout(None, &config), Duration::from_secs(600));
    }

    #[test]
    fn a_200_to_try_change_is_unknown_and_a_reasonless_404_is_not_an_unknown_operation() {
        let dir = private_dir();
        let socket = dir.path().join("dux.sock");
        let _fake = FakeDux::unix(&socket, |seen| match seen.path.as_str() {
            "/api/v1/build" => Reply::json(200, BUILD),
            path if path.starts_with("/api/v1/sessions/s1/kill") => Reply::json(200, "{}"),
            path if path.contains("op-reasonless") => Reply::json(404, "{}"),
            _ => Reply::with_headers(
                404,
                &[
                    (crate::answer::REASON_HEADER, "unknown".to_string()),
                    (crate::answer::SUBJECT_HEADER, "operation".to_string()),
                ],
                r#"{"error":"unknown","message":"That operation record is not there."}"#,
            ),
        });
        let lock_path = dir.path().join("dux.lock");
        let _lock = crate::lockfile::SingleInstanceLock::acquire(&lock_path).unwrap();
        std::fs::write(
            &lock_path,
            format!(
                "{}\ncontrol-socket={}\n",
                std::process::id(),
                socket.display()
            ),
        )
        .unwrap();
        let client = connect(&Target::Local, &lock_path).unwrap();
        let unexpected = client
            .try_change(Method::Post, "/api/v1/sessions/s1/kill", None, None)
            .unwrap_err();
        assert_eq!(unexpected.error.exit, Exit::Unknown, "{}", unexpected.error);

        let reasonless = client.operation("op-reasonless").unwrap_err();
        assert_eq!(reasonless.exit, Exit::Failed);
        assert!(
            !reasonless.message.contains("knows no operation"),
            "{}",
            reasonless.message
        );

        let unknown = client.operation("op-missing").unwrap_err();
        assert_eq!(unknown.exit, Exit::Failed);
        assert!(
            unknown.message.contains("op-missing"),
            "{}",
            unknown.message
        );
    }

    #[test]
    fn non_dux_server_error_on_a_change_uses_full_sentences_for_html_empty_and_short_bodies() {
        let (_fake, addr) = FakeDux::tcp(|seen| match seen.path.as_str() {
            "/api/v1/auth/status" => Reply::json(
                200,
                r#"{"password_set":false,"required_here":false,"signed_in":false}"#,
            ),
            "/api/v1/build" => Reply::json(200, BUILD),
            path if path.starts_with("/api/v1/change-html") => Reply::with_headers(
                502,
                &[],
                "<html><body><h1>502 Bad Gateway</h1></body></html>",
            ),
            path if path.starts_with("/api/v1/change-empty") => Reply::with_headers(504, &[], ""),
            path if path.starts_with("/api/v1/change-short") => {
                Reply::with_headers(500, &[], "upstream timed out")
            }
            _ => Reply::json(404, "{}"),
        });
        let dir = private_dir();
        let url = format!("http://{addr}");
        let target = Target::Remote {
            name: "work".to_string(),
            remote: crate::client::remotes::Remote {
                url: url.clone(),
                insecure: false,
                token: None,
                instance: None,
            },
        };
        let client = connect(&target, &dir.path().join("dux.lock")).unwrap();
        let expected_target = format!("work ({url})");

        let html = client
            .change(Method::Post, "/api/v1/change-html", None)
            .unwrap_err();
        assert_eq!(html.exit, Exit::Unknown, "{html}");
        assert_eq!(
            html.message,
            format!(
                "{expected_target} answered the change with server error 502, so whether the \
                 change was made is unknown. Check before running it again."
            )
        );
        assert!(!html.message.contains("<html"), "{html}");
        assert!(!html.message.contains("dux answered"), "{html}");

        let empty = client
            .change(Method::Post, "/api/v1/change-empty", None)
            .unwrap_err();
        assert_eq!(empty.exit, Exit::Unknown, "{empty}");
        assert_eq!(
            empty.message,
            format!(
                "{expected_target} answered the change with server error 504, so whether the \
                 change was made is unknown. Check before running it again."
            )
        );
        assert!(!empty.message.contains("dux answered"), "{empty}");

        let short = client
            .change(Method::Post, "/api/v1/change-short", None)
            .unwrap_err();
        assert_eq!(short.exit, Exit::Unknown, "{short}");
        assert_eq!(
            short.message,
            format!(
                "{expected_target} answered the change with server error 500, so whether the \
                 change was made is unknown. It said: \"upstream timed out\". Check before \
                 running it again."
            )
        );
        assert!(!short.message.contains("dux answered"), "{short}");
    }
}
