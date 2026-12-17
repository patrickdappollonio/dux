//! How a CLI's hook or plugin tells the dux that started it which conversation its
//! tab shows: a signed line in the terminal, or a report over the control socket.
//!
//! **The signed line** is the text of an `OSC 0`, `1` or `2` (a title or icon
//! name): `DUX1 <cli> <pid> <unix ms> <id or -> <used 0|1> [<name>=<value> …] <mac>`,
//! where `<mac>` is the first 32 hex digits of the SHA-256 of the text before it,
//! without the space, then `:` and the launch's secret. A hook whose output Claude
//! writes to the terminal, or a plugin running in the terminal's own process, prints
//! it. Each `<name>=<value>` word says one more thing: `status=<word>` is the
//! [`TurnStatus`] of the conversation on screen. A word whose name or value this dux
//! does not know is left unread, and so is any word without `=`.
//!
//! **The socket report** is a JSON body posted to `/api/v1/conversation-reports`
//! on the control socket, carrying the launch's secret itself, for a hook that
//! has no terminal of the tab.
//!
//! Both carry what the launch's environment gives them: the secret in
//! `DUX_REPORT_TOKEN`, the socket's path in `DUX_REPORT_SOCKET` and this dux's
//! path in `DUX_REPORT_BIN`, which runs `dux report-conversation <cli>`.

use std::path::{Path, PathBuf};
use std::sync::{OnceLock, PoisonError, RwLock};

use serde::{Deserialize, Serialize};
use sha2::{Digest as _, Sha256};

use super::{ConversationId, Report, ReportEvent, ReportOrigin};

use crate::known_cli::KnownCli;

/// What a signed line's text starts with.
pub const SIGNED_LINE_PREFIX: &str = "DUX1 ";

/// How many hex digits of the signature a signed line carries.
const SIGNED_MAC_DIGITS: usize = 32;

/// The variable that carries the launch's secret.
pub const TOKEN_VARIABLE: &str = "DUX_REPORT_TOKEN";

/// The variable that carries the control socket's path.
pub const SOCKET_VARIABLE: &str = "DUX_REPORT_SOCKET";

/// The variable that carries the path of the dux that started the launch.
pub const BIN_VARIABLE: &str = "DUX_REPORT_BIN";

/// The path the socket report is posted to.
pub const REPORT_ROUTE: &str = "/api/v1/conversation-reports";

/// The text of a signed line about `event`, made by process `pid` of `cli` at
/// `time_ms`, signed with `secret`.
pub fn signed_line(
    cli: KnownCli,
    pid: u32,
    time_ms: u64,
    event: &ReportEvent,
    secret: &str,
) -> String {
    let (id, used) = match event {
        ReportEvent::Showing { id, used } => (id.as_str(), if *used { "1" } else { "0" }),
        ReportEvent::NothingOpen => ("-", "0"),
    };
    let body = format!("{SIGNED_LINE_PREFIX}{cli} {pid} {time_ms} {id} {used}");
    let mac = line_signature(&body, secret);
    format!("{body} {mac}")
}

/// The name of the signed line's word that carries a [`TurnStatus`].
const STATUS_WORD: &str = "status";

/// What dux's own plugin or hook says the conversation on screen is doing.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TurnStatus {
    /// A turn is running.
    Working,
    /// It waits for the person to allow something.
    Permission,
    /// It waits for the person's answer.
    Question,
    /// Its last turn finished.
    Finished,
    /// Its last turn was stopped before it finished.
    Interrupted,
    /// Its last turn failed.
    Failed,
    /// No turn has run since it opened.
    Idle,
}

impl TurnStatus {
    /// Every status.
    const ALL: [Self; 7] = [
        Self::Working,
        Self::Permission,
        Self::Question,
        Self::Finished,
        Self::Interrupted,
        Self::Failed,
        Self::Idle,
    ];

    /// Its word in a signed line or a socket report.
    pub fn word(self) -> &'static str {
        match self {
            Self::Working => "working",
            Self::Permission => "permission",
            Self::Question => "question",
            Self::Finished => "finished",
            Self::Interrupted => "interrupted",
            Self::Failed => "failed",
            Self::Idle => "idle",
        }
    }

    /// The status `word` names; `None` for a word this dux does not know.
    pub fn from_word(word: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|status| status.word() == word)
    }
}

/// A signed line, once checked: the report of its conversation, and the status its
/// words gave.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct SignedLine {
    /// What it says is on screen.
    pub(crate) report: Report,
    /// What the conversation on screen is doing, when the line said it.
    pub(crate) status: Option<TurnStatus>,
}

/// [`signed_line`] with a [`TurnStatus`] word, as dux's `OpenCode` plugin writes it.
#[cfg(test)]
pub(crate) fn signed_line_saying(
    cli: KnownCli,
    pid: u32,
    time_ms: u64,
    event: &ReportEvent,
    status: TurnStatus,
    secret: &str,
) -> String {
    let unsigned = signed_line(cli, pid, time_ms, event, secret);
    let (body, _) = unsigned
        .rsplit_once(' ')
        .expect("a signed line ends in its mac");
    let body = format!("{body} {STATUS_WORD}={}", status.word());
    let mac = line_signature(&body, secret);
    format!("{body} {mac}")
}

/// Why a signed line was not accepted. Never carries the secret.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum LineFault {
    /// The signature does not match this launch's secret.
    Signature,
    /// The line does not have the fields of a signed line.
    Malformed,
    /// It names a CLI other than the one this launch runs.
    OtherCli,
    /// The id it names is not a valid conversation id.
    InvalidId,
}

impl std::fmt::Display for LineFault {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(match self {
            Self::Signature => "its signature does not match this launch",
            Self::Malformed => "it is not a signed line dux reads",
            Self::OtherCli => "it names a CLI this launch does not run",
            Self::InvalidId => "it names no valid conversation id",
        })
    }
}

/// Read and check one signed line, a title starting with [`SIGNED_LINE_PREFIX`],
/// against the secret and CLI of the launch in the tab.
pub(crate) fn read_signed_line(
    line: &[u8],
    secret: &str,
    cli: KnownCli,
) -> Result<SignedLine, LineFault> {
    let text = std::str::from_utf8(line).map_err(|_| LineFault::Malformed)?;
    let (body, mac) = text.rsplit_once(' ').ok_or(LineFault::Malformed)?;
    if !same_text(&line_signature(body, secret), &mac.to_ascii_lowercase()) {
        return Err(LineFault::Signature);
    }
    let fields: Vec<&str> = body
        .strip_prefix(SIGNED_LINE_PREFIX)
        .ok_or(LineFault::Malformed)?
        .split(' ')
        .collect();
    let [named, pid, time_ms, id, used, words @ ..] = fields.as_slice() else {
        return Err(LineFault::Malformed);
    };
    if KnownCli::by_name(named) != Some(cli) {
        return Err(LineFault::OtherCli);
    }
    let pid = pid.parse::<u32>().map_err(|_| LineFault::Malformed)?;
    let time_ms = time_ms.parse::<u64>().map_err(|_| LineFault::Malformed)?;
    let used = match *used {
        "0" => false,
        "1" => true,
        _ => return Err(LineFault::Malformed),
    };
    let event = if *id == "-" {
        ReportEvent::NothingOpen
    } else {
        ReportEvent::Showing {
            id: ConversationId::parse(id).ok_or(LineFault::InvalidId)?,
            used,
        }
    };
    let status = words
        .iter()
        .filter_map(|word| word.split_once('='))
        .filter(|(name, _)| *name == STATUS_WORD)
        .find_map(|(_, value)| TurnStatus::from_word(value));
    Ok(SignedLine {
        report: Report {
            origin: ReportOrigin::Feature,
            time_ms,
            pid: Some(pid),
            event,
        },
        status,
    })
}

/// The process a signed line names, read before its signature is checked so
/// the process can be looked at while it still runs.
pub(crate) fn signed_line_pid(line: &[u8]) -> Option<u32> {
    let text = std::str::from_utf8(line).ok()?;
    text.strip_prefix(SIGNED_LINE_PREFIX)?
        .split(' ')
        .nth(1)?
        .parse()
        .ok()
}

/// The first [`SIGNED_MAC_DIGITS`] hex digits of the SHA-256 of `<body>:<secret>`.
fn line_signature(body: &str, secret: &str) -> String {
    let mut hasher = Sha256::new();
    hasher.update(body.as_bytes());
    hasher.update(b":");
    hasher.update(secret.as_bytes());
    let mut hex = crate::text::hex_lower(&hasher.finalize());
    hex.truncate(SIGNED_MAC_DIGITS);
    hex
}

/// Compare two strings without stopping at the first difference.
pub(crate) fn same_text(a: &str, b: &str) -> bool {
    a.len() == b.len()
        && a.bytes()
            .zip(b.bytes())
            .fold(0u8, |acc, (x, y)| acc | (x ^ y))
            == 0
}

/// The most characters of a report's own text that `dux.log` gets.
const LOGGED_TEXT_CHARS: usize = 32;

/// `text` as `dux.log` may carry it: control and text-reordering characters taken
/// out, cut to [`LOGGED_TEXT_CHARS`] characters with a mark where it was cut.
pub(crate) fn loggable(text: &str) -> String {
    let mut clean = text
        .chars()
        .filter(|c| !c.is_control() && !reorders_hides_or_splits(*c));
    let mut shown: String = clean.by_ref().take(LOGGED_TEXT_CHARS).collect();
    if clean.next().is_some() {
        shown.push('…');
    }
    shown
}

/// Whether `c` changes how the text around it reads without showing itself.
fn reorders_hides_or_splits(c: char) -> bool {
    matches!(
        c,
        '\u{ad}'
            | '\u{61c}'
            | '\u{180e}'
            | '\u{200b}'..='\u{200f}'
            | '\u{2028}'..='\u{202e}'
            | '\u{2060}'..='\u{2064}'
            | '\u{2066}'..='\u{206f}'
            | '\u{feff}'
            | '\u{fff9}'..='\u{fffb}'
            | '\u{e0000}'..='\u{e007f}'
    )
}

/// What a socket report says is on screen.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SocketEvent {
    /// The conversation `id` is on screen and holds no message yet, as far as
    /// the hook knows.
    Showing,
    /// The conversation `id` is on screen and holds a message.
    Used,
    /// The person chose the conversation `id`: loaded it, or sent a message in
    /// it. It holds a message.
    Chosen,
    /// No conversation is on screen. It changes nothing.
    Nothing,
}

/// The body of a report posted to [`REPORT_ROUTE`].
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct SocketReport {
    /// The launch's secret, from [`TOKEN_VARIABLE`].
    pub token: String,
    /// The CLI the hook ran in, as `KnownCli::as_str` spells it.
    pub cli: String,
    /// What is on screen.
    pub event: SocketEvent,
    /// The conversation, for every event but [`SocketEvent::Nothing`].
    #[serde(default)]
    pub id: Option<String>,
    /// When the hook ran, in milliseconds since the Unix epoch.
    pub time_ms: u64,
    /// The file the CLI keeps the conversation in, when its hook names one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub transcript_path: Option<String>,
    /// What the conversation on screen is doing, as a [`TurnStatus`] word, when
    /// the hook says it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub status: Option<String>,
}

impl std::fmt::Display for SocketEvent {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(match self {
            Self::Showing => "showing",
            Self::Used => "used",
            Self::Chosen => "chosen",
            Self::Nothing => "nothing",
        })
    }
}

impl SocketReport {
    /// What the report says the conversation on screen is doing; `None` when it
    /// says nothing this dux knows.
    pub(crate) fn turn_status(&self) -> Option<TurnStatus> {
        self.status.as_deref().and_then(TurnStatus::from_word)
    }

    /// The report, once checked against the launch that runs `cli`, as the
    /// engine accepts it; `Err` names what is wrong.
    pub(crate) fn read(&self, cli: KnownCli) -> Result<Report, LineFault> {
        if KnownCli::by_name(&self.cli) != Some(cli) {
            return Err(LineFault::OtherCli);
        }
        let id = || {
            self.id
                .as_deref()
                .and_then(ConversationId::parse)
                .ok_or(LineFault::InvalidId)
        };
        let event = match self.event {
            SocketEvent::Showing => ReportEvent::Showing {
                id: id()?,
                used: false,
            },
            SocketEvent::Used | SocketEvent::Chosen => ReportEvent::Showing {
                id: id()?,
                used: true,
            },
            SocketEvent::Nothing => ReportEvent::NothingOpen,
        };
        Ok(Report {
            origin: ReportOrigin::Feature,
            time_ms: self.time_ms,
            pid: None,
            event,
        })
    }
}

/// Where a launch's hook finds this dux: its own path, taken once at start-up,
/// and the control socket it serves, while it serves one.
static REPORT_BINARY: OnceLock<PathBuf> = OnceLock::new();
static REPORT_SOCKET: RwLock<Option<PathBuf>> = RwLock::new(None);

/// Remember this dux's own path, for [`BIN_VARIABLE`]. Called once at start-up,
/// before an update can replace the file.
pub fn set_report_binary(path: PathBuf) {
    let _ = REPORT_BINARY.set(path);
}

/// This dux's own path, as [`set_report_binary`] recorded it.
pub fn report_binary() -> Option<&'static Path> {
    REPORT_BINARY.get().map(PathBuf::as_path)
}

/// Remember the control socket this dux serves, for [`SOCKET_VARIABLE`].
pub(crate) fn set_report_socket(path: Option<&Path>) {
    *REPORT_SOCKET
        .write()
        .unwrap_or_else(PoisonError::into_inner) = path.map(Path::to_path_buf);
}

/// Whether this dux serves a control socket that a report posted over it
/// reaches.
pub(crate) fn serves_report_socket() -> bool {
    #[cfg(test)]
    {
        test_hooks::SERVES_SOCKET.with(std::cell::Cell::get)
    }
    #[cfg(not(test))]
    {
        REPORT_SOCKET
            .read()
            .unwrap_or_else(PoisonError::into_inner)
            .is_some()
    }
}

/// Whether this dux has said in `dux.log` that a CLI which reports only over
/// the control socket runs untracked without one.
#[cfg(not(test))]
static SAID_NO_SOCKET: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

/// Say once in `dux.log` that `cli`'s tabs run as configured, because this dux
/// serves no control socket for its reports to reach.
pub(crate) fn say_no_socket_once(cli: KnownCli) {
    #[cfg(test)]
    let first = !test_hooks::SAID_NO_SOCKET.with(|said| said.replace(true));
    #[cfg(not(test))]
    let first = !SAID_NO_SOCKET.swap(true, std::sync::atomic::Ordering::Relaxed);
    if first {
        crate::logger::warn(&format!(
            "{} tabs continue the folder's last conversation with the provider's resume_args \
             and dux keeps no conversation of theirs, because this dux serves no control socket \
             for their reports; they keep their own again once dux starts with its socket.",
            cli.display_name()
        ));
    }
}

/// What a test sets in place of this process's control socket, per thread.
#[cfg(test)]
pub(crate) mod test_hooks {
    use std::cell::Cell;

    thread_local! {
        /// Whether this dux serves its control socket; tests run as one that does.
        pub(crate) static SERVES_SOCKET: Cell<bool> = const { Cell::new(true) };
        /// Whether `dux.log` has said that there is no socket.
        pub(crate) static SAID_NO_SOCKET: Cell<bool> = const { Cell::new(false) };
    }
}

/// The variables a launch whose hooks report through the helper gets, for its
/// secret `secret`. A variable whose value dux does not have is left out, and
/// the helper then sends nothing that needs it.
pub fn report_variables(secret: &str) -> Vec<(String, String)> {
    let socket = REPORT_SOCKET
        .read()
        .unwrap_or_else(PoisonError::into_inner)
        .clone();
    let mut variables = vec![(TOKEN_VARIABLE.to_string(), secret.to_string())];
    if let Some(socket) = socket.as_deref().and_then(Path::to_str) {
        variables.push((SOCKET_VARIABLE.to_string(), socket.to_string()));
    }
    if let Some(binary) = report_binary().and_then(Path::to_str) {
        variables.push((BIN_VARIABLE.to_string(), binary.to_string()));
    }
    variables
}

/// A launch's variables for a CLI whose hooks report through the helper: its
/// update switch `no_update`, then [`report_variables`].
pub(crate) fn launch_variables(no_update: (&str, &str), secret: &str) -> Vec<(String, String)> {
    let mut variables = vec![(no_update.0.to_string(), no_update.1.to_string())];
    variables.extend(report_variables(secret));
    variables
}

#[cfg(test)]
mod tests {
    use super::*;

    const SECRET: &str = "duxtrialtoken0123456789abcdefABCD";
    const EARLIER_SECRET: &str = "earliertoken0123456789abcdefABCDE";

    fn showing(id: &str) -> ReportEvent {
        ReportEvent::Showing {
            id: ConversationId::parse(id).unwrap(),
            used: true,
        }
    }

    #[test]
    fn a_signed_line_reads_back_and_a_changed_id_or_an_earlier_secret_does_not() {
        let line = signed_line(
            crate::known_cli::claude::CLI,
            4242,
            1_797_355_405_123,
            &showing("abc-1"),
            SECRET,
        );
        let read =
            read_signed_line(line.as_bytes(), SECRET, crate::known_cli::claude::CLI).unwrap();
        assert_eq!(read.status, None);
        let report = read.report;
        assert_eq!(report.event, showing("abc-1"));
        assert_eq!(report.pid, Some(4242));
        assert_eq!(report.time_ms, 1_797_355_405_123);
        assert_eq!(report.origin, ReportOrigin::Feature);

        let changed = line.replace(" abc-1 ", " abc-2 ");
        assert_eq!(
            read_signed_line(changed.as_bytes(), SECRET, crate::known_cli::claude::CLI),
            Err(LineFault::Signature)
        );
        let earlier = signed_line(
            crate::known_cli::claude::CLI,
            4242,
            1,
            &showing("abc-1"),
            EARLIER_SECRET,
        );
        assert_eq!(
            read_signed_line(earlier.as_bytes(), SECRET, crate::known_cli::claude::CLI),
            Err(LineFault::Signature)
        );
    }

    #[test]
    fn a_signed_line_carries_a_thirty_two_digit_mac_of_the_text_before_it() {
        let line = signed_line(
            crate::known_cli::opencode::CLI,
            7,
            10,
            &ReportEvent::NothingOpen,
            SECRET,
        );
        let (body, mac) = line.rsplit_once(' ').unwrap();
        assert_eq!(body, "DUX1 opencode 7 10 - 0");
        let mut hasher = Sha256::new();
        hasher.update(format!("{body}:{SECRET}").as_bytes());
        let full = crate::text::hex_lower(&hasher.finalize());
        assert_eq!(mac, &full[..32]);
        let report =
            read_signed_line(line.as_bytes(), SECRET, crate::known_cli::opencode::CLI).unwrap();
        assert_eq!(report.report.event, ReportEvent::NothingOpen);
    }

    /// A line the plugin wrote with `words` after the used field, signed.
    fn line_with_words(words: &str) -> String {
        let body = format!("DUX1 opencode 7 10 ses_a 1{words}");
        format!("{body} {}", line_signature(&body, SECRET))
    }

    #[test]
    fn a_status_word_is_read_and_a_word_this_dux_does_not_know_is_left_unread() {
        let read = |words: &str| {
            read_signed_line(
                line_with_words(words).as_bytes(),
                SECRET,
                crate::known_cli::opencode::CLI,
            )
        };
        for status in TurnStatus::ALL {
            let line = read(&format!(" status={}", status.word())).expect("read");
            assert_eq!(line.status, Some(status));
            assert_eq!(line.report.event, showing("ses_a"));
        }
        for unknown in [
            " status=dreaming",
            " mood=working",
            " working",
            " later=1 status=nope",
        ] {
            let line = read(unknown).expect("an unknown word is no fault");
            assert_eq!(line.status, None, "{unknown}");
            assert_eq!(line.report.event, showing("ses_a"), "{unknown}");
        }
        assert_eq!(
            read(" later=1 status=question").expect("read").status,
            Some(TurnStatus::Question),
            "a word added before it leaves it read"
        );
    }

    #[test]
    fn a_status_word_is_covered_by_the_signature() {
        let line = line_with_words(" status=working").replace("status=working", "status=failed");
        assert_eq!(
            read_signed_line(line.as_bytes(), SECRET, crate::known_cli::opencode::CLI),
            Err(LineFault::Signature)
        );
    }

    #[test]
    fn a_line_for_another_cli_or_with_an_invalid_id_is_refused_even_when_signed() {
        let line = signed_line(crate::known_cli::grok::CLI, 7, 10, &showing("abc"), SECRET);
        assert_eq!(
            read_signed_line(line.as_bytes(), SECRET, crate::known_cli::claude::CLI),
            Err(LineFault::OtherCli)
        );
        let body = "DUX1 claude 7 10 --resume 1";
        let forged_id = format!("{body} {}", line_signature(body, SECRET));
        assert_eq!(
            read_signed_line(forged_id.as_bytes(), SECRET, crate::known_cli::claude::CLI),
            Err(LineFault::InvalidId)
        );
    }

    #[test]
    fn loggable_text_has_nothing_that_reorders_hides_or_splits_it() {
        let wild = "co\u{202e}lipoc\u{2066}x\u{2069}\u{200b}\u{200d}\u{feff}\u{2028}y\u{2029}\u{ad}\u{e0041}z\u{1b}";
        assert_eq!(loggable(wild), "colipocxyz");
        assert_eq!(loggable("naïve 日本"), "naïve 日本");
    }

    #[test]
    fn a_socket_report_reads_its_event_and_refuses_another_cli_or_a_missing_id() {
        let report = |event, id: Option<&str>, cli: &str| SocketReport {
            token: SECRET.to_string(),
            cli: cli.to_string(),
            event,
            id: id.map(str::to_string),
            time_ms: 5,
            transcript_path: None,
            status: None,
        };
        assert_eq!(
            report(SocketEvent::Used, Some("abc"), "codex")
                .read(crate::known_cli::codex::CLI)
                .map(|r| r.event),
            Ok(showing("abc"))
        );
        assert_eq!(
            report(SocketEvent::Showing, Some("abc"), "codex")
                .read(crate::known_cli::codex::CLI)
                .map(|r| r.event),
            Ok(ReportEvent::Showing {
                id: ConversationId::parse("abc").unwrap(),
                used: false
            })
        );
        assert_eq!(
            report(SocketEvent::Nothing, None, "agy")
                .read(crate::known_cli::agy::CLI)
                .map(|r| r.event),
            Ok(ReportEvent::NothingOpen)
        );
        assert_eq!(
            report(SocketEvent::Used, Some("abc"), "grok").read(crate::known_cli::codex::CLI),
            Err(LineFault::OtherCli)
        );
        assert_eq!(
            report(SocketEvent::Used, None, "codex").read(crate::known_cli::codex::CLI),
            Err(LineFault::InvalidId)
        );
    }
}
