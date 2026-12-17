//! The Program Status Protocol, OSC 7501 revision 0.4: what a program tells its
//! terminal about its own work, and the records one terminal keeps from it.
//!
//! Everything in a report is untrusted: any bytes the program shows, a file it
//! prints included, can carry one. Every limit below is a hard cap on what one
//! report can make dux store or do.

use std::collections::BTreeMap;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, PoisonError};

use base64::Engine as _;
use base64::engine::{DecodePaddingMode, GeneralPurpose, GeneralPurposeConfig};

/// Longest whole sequence, `OSC` through `ST`.
pub(crate) const MAX_SEQUENCE_LEN: usize = 4096;
const MAX_KEY_LEN: usize = 16;
const MAX_MSG_ENCODED: usize = 2732;
const MAX_MSG_DECODED: usize = 2048;
const MAX_TITLE_ENCODED: usize = 256;
const MAX_TITLE_DECODED: usize = 192;
const MAX_APP_LEN: usize = 32;
const MAX_ID_LEN: usize = 128;
const MAX_SEGMENT_LEN: usize = 32;
const MAX_ID_DEPTH: usize = 8;
/// Most records one terminal keeps; a new record past it removes the one updated
/// least recently.
pub const MAX_RECORDS: usize = 256;

/// The start of an OSC 7501 payload, after `ESC ]`.
pub(crate) const STATUS_OSC: &[u8] = b"7501;";

/// The support reply of revision 0.4, without its terminator.
const SUPPORT_REPLY: &[u8] =
    b"\x1b]7501;?:states=idle,working,done,blocked,error:kinds=permission,question,auth";

/// Standard base64 with optional padding.
const BASE64: GeneralPurpose = GeneralPurpose::new(
    &base64::alphabet::STANDARD,
    GeneralPurposeConfig::new()
        .with_decode_padding_mode(DecodePaddingMode::Indifferent)
        .with_decode_allow_trailing_bits(true),
);

/// What a record says its program is doing.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ProgramState {
    /// At rest, waiting for the person's next instruction.
    Idle,
    /// Running, with a percentage from 0 to 100 when the program gave one.
    Working {
        /// How far along, from 0 to 100; `None` is indeterminate.
        progress: Option<u8>,
    },
    /// Finished a piece of work the person has not looked at yet.
    Done,
    /// Cannot go on until the person does something.
    Blocked {
        /// What the person has to do, when the program said.
        kind: Option<BlockedKind>,
        /// How far along, from 0 to 100; `None` is indeterminate.
        progress: Option<u8>,
    },
    /// Failed and stopped.
    Error,
}

impl ProgramState {
    /// Whether the state ends with its process or at the next shell prompt.
    fn is_running(self) -> bool {
        match self {
            Self::Working { .. } | Self::Blocked { .. } => true,
            Self::Idle | Self::Done | Self::Error => false,
        }
    }
}

/// What a blocked program waits for.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BlockedKind {
    /// Approval to do something.
    Permission,
    /// An answer the person must type.
    Question,
    /// A login, token or credential.
    Auth,
}

/// Text a program reported (`msg` or `title`): one line, with no control
/// character, text direction override or other invisible formatting character.
/// Its `Debug` form gives only its length, so a log line cannot carry it.
#[derive(Clone, PartialEq, Eq)]
pub struct ReportedText(String);

impl ReportedText {
    /// The text.
    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl std::fmt::Debug for ReportedText {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "ReportedText({} chars)", self.0.chars().count())
    }
}

/// What the last report for one id said.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ProgramRecord {
    id: Option<String>,
    state: ProgramState,
    app: Option<String>,
    title: Option<ReportedText>,
    msg: Option<ReportedText>,
}

impl ProgramRecord {
    /// The record's id path, `None` for the root record.
    pub fn id(&self) -> Option<&str> {
        self.id.as_deref()
    }

    /// What the program is doing.
    pub fn state(&self) -> ProgramState {
        self.state
    }

    /// The `app` this report carried itself; [`ProgramStatus::app_of`] also
    /// looks at its ancestors.
    pub fn own_app(&self) -> Option<&str> {
        self.app.as_deref()
    }

    /// The record's short label.
    pub fn title(&self) -> Option<&ReportedText> {
        self.title.as_ref()
    }

    /// The one line saying what the record is doing, waiting for or finished.
    pub fn msg(&self) -> Option<&ReportedText> {
        self.msg.as_ref()
    }

    /// The key the record is stored under: the root record's is empty.
    fn key(&self) -> &str {
        self.id.as_deref().unwrap_or("")
    }
}

/// A report that passed every check.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum Report {
    /// Replace the record with this id.
    Set(ProgramRecord),
    /// Remove the record with this id and every record beneath it; with no id,
    /// every record.
    Clear { id: Option<String> },
}

/// How a sequence was ended, so its answer ends the same way.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Terminator {
    /// `BEL`.
    Bel,
    /// `ESC \`.
    St,
}

impl Terminator {
    pub(crate) fn len(self) -> usize {
        self.bytes().len()
    }

    fn bytes(self) -> &'static [u8] {
        match self {
            Self::Bel => b"\x07",
            Self::St => b"\x1b\\",
        }
    }
}

/// Something in a terminal's output that changes its records or asks about them,
/// in the order the output carried them.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum StatusSignal {
    /// An OSC 7501 report.
    Report(Report),
    /// The support question `OSC 7501 ; ?`; `ends_at` is the offset just past it
    /// in the read that completed it, where its answer goes among the replies.
    SupportQuestion {
        ends_at: usize,
        terminator: Terminator,
    },
    /// A full reset (`RIS`).
    FullReset,
    /// A shell prompt began (`OSC 133 ; A`).
    PromptStart,
}

/// The signal an OSC carries, from its payload (the bytes between `ESC ]` and the
/// terminator); `None` for another OSC or a report that must be dropped.
pub(crate) fn signal_in_osc(
    payload: &[u8],
    terminator: Terminator,
    ends_at: usize,
) -> Option<StatusSignal> {
    if let Some(body) = payload.strip_prefix(STATUS_OSC) {
        if body == b"?" {
            return Some(StatusSignal::SupportQuestion {
                ends_at,
                terminator,
            });
        }
        let sequence_len = 2 + payload.len() + terminator.len();
        return parse_report(body, sequence_len).map(StatusSignal::Report);
    }
    let prompt = payload
        .strip_prefix(b"133;A")
        .is_some_and(|rest| rest.is_empty() || rest.starts_with(b";"));
    prompt.then_some(StatusSignal::PromptStart)
}

/// Whether a launch of `provider` listens to its program's status, and so
/// answers its support question: yes unless the provider's `track_status` is false.
pub(crate) fn launch_listens(provider: &crate::config::ProviderCommandConfig) -> bool {
    provider.tracks_status()
}

/// The answer to the support question, ended like the question.
pub(crate) fn support_reply(terminator: Terminator) -> Vec<u8> {
    [SUPPORT_REPLY, terminator.bytes()].concat()
}

/// The values a report's pairs gave, the last of each key winning.
#[derive(Default)]
struct Pairs<'body> {
    state: Option<&'body [u8]>,
    id: Option<&'body [u8]>,
    kind: Option<&'body [u8]>,
    progress: Option<&'body [u8]>,
    app: Option<&'body [u8]>,
    title: Option<ReportedText>,
    msg: Option<ReportedText>,
}

/// Parse the body of a report (the bytes after `7501;`); `None` when the report
/// must be dropped whole.
fn parse_report(body: &[u8], sequence_len: usize) -> Option<Report> {
    if sequence_len > MAX_SEQUENCE_LEN {
        return None;
    }
    let mut pairs = Pairs::default();
    for pair in body.split(|&b| b == b':') {
        let Some(split) = pair.iter().position(|&b| b == b'=') else {
            continue;
        };
        let key = pair[..split].trim_ascii();
        let value = pair[split + 1..].trim_ascii();
        let well_formed = !key.is_empty()
            && key.iter().all(u8::is_ascii_lowercase)
            && value.iter().all(|&b| is_value_byte(b));
        if !well_formed {
            continue;
        }
        if key.len() > MAX_KEY_LEN {
            return None;
        }
        match key {
            b"state" => pairs.state = Some(value),
            b"id" if !id_within_limits(value) => return None,
            b"id" => pairs.id = Some(value),
            b"kind" => pairs.kind = Some(value),
            b"progress" => pairs.progress = Some(value),
            b"app" if value.len() > MAX_APP_LEN => return None,
            b"app" => pairs.app = Some(value),
            b"title" => {
                pairs.title = decode_text(value, MAX_TITLE_ENCODED, MAX_TITLE_DECODED).ok()?;
            }
            b"msg" => pairs.msg = decode_text(value, MAX_MSG_ENCODED, MAX_MSG_DECODED).ok()?,
            _ => {}
        }
    }
    let id = match pairs.id {
        Some(id) => Some(record_id(id)?),
        None => None,
    };
    let progress = pairs.progress.and_then(percent);
    let state = match pairs.state? {
        b"idle" => ProgramState::Idle,
        b"working" => ProgramState::Working { progress },
        b"done" => ProgramState::Done,
        b"blocked" => ProgramState::Blocked {
            kind: pairs.kind.and_then(blocked_kind),
            progress,
        },
        b"error" => ProgramState::Error,
        b"clear" => return Some(Report::Clear { id }),
        _ => return None,
    };
    Some(Report::Set(ProgramRecord {
        id,
        state,
        app: pairs.app.filter(|app| is_app(app)).map(ascii_string),
        title: pairs.title,
        msg: pairs.msg,
    }))
}

fn is_value_byte(b: u8) -> bool {
    b.is_ascii_alphanumeric() || matches!(b, b'_' | b'.' | b',' | b'+' | b'/' | b'=' | b'-')
}

fn is_name_byte(b: u8) -> bool {
    b.is_ascii_alphanumeric() || matches!(b, b'_' | b'.' | b'+' | b'-')
}

fn is_app(value: &[u8]) -> bool {
    (1..=MAX_APP_LEN).contains(&value.len()) && value.iter().all(|&b| is_name_byte(b))
}

/// Whether an id keeps to the limits on its length, its segments' lengths and
/// its depth; one that breaks them drops its report whatever id follows it.
fn id_within_limits(value: &[u8]) -> bool {
    value.len() <= MAX_ID_LEN
        && value.split(|&b| b == b'/').count() <= MAX_ID_DEPTH
        && value
            .split(|&b| b == b'/')
            .all(|segment| segment.len() <= MAX_SEGMENT_LEN)
}

/// The id as text, or `None` when it breaks the grammar or a limit.
fn record_id(value: &[u8]) -> Option<String> {
    let grammatical = value
        .split(|&b| b == b'/')
        .all(|segment| !segment.is_empty() && segment.iter().all(|&b| is_name_byte(b)));
    (id_within_limits(value) && grammatical).then(|| ascii_string(value))
}

fn ascii_string(value: &[u8]) -> String {
    value.iter().copied().map(char::from).collect()
}

/// An integer from 0 to 100; anything else is absent.
fn percent(value: &[u8]) -> Option<u8> {
    if !(1..=3).contains(&value.len()) || !value.iter().all(u8::is_ascii_digit) {
        return None;
    }
    let number = value
        .iter()
        .fold(0u16, |n, digit| n * 10 + u16::from(digit - b'0'));
    u8::try_from(number).ok().filter(|n| *n <= 100)
}

fn blocked_kind(value: &[u8]) -> Option<BlockedKind> {
    match value {
        b"permission" => Some(BlockedKind::Permission),
        b"question" => Some(BlockedKind::Question),
        b"auth" => Some(BlockedKind::Auth),
        _ => None,
    }
}

/// A free-text value that must drop its whole report.
struct DropsReport;

/// Decode a free-text value; `None` is text that was empty once its invisible
/// characters were taken out.
fn decode_text(
    value: &[u8],
    max_encoded: usize,
    max_decoded: usize,
) -> Result<Option<ReportedText>, DropsReport> {
    if value.len() > max_encoded {
        return Err(DropsReport);
    }
    let bytes = BASE64.decode(value).map_err(|_| DropsReport)?;
    if bytes.len() > max_decoded {
        return Err(DropsReport);
    }
    let text = String::from_utf8(bytes).map_err(|_| DropsReport)?;
    if text.chars().any(char::is_control) {
        return Err(DropsReport);
    }
    let shown: String = text.chars().filter(|c| !is_invisible(*c)).collect();
    Ok((!shown.is_empty()).then_some(ReportedText(shown)))
}

/// Whether `c` changes how text around it is drawn, or draws as nothing.
/// The zero-width joiner and non-joiner stay: they shape emoji and scripts.
fn is_invisible(c: char) -> bool {
    crate::bidi::is_bidi_control(c)
        || matches!(
            c,
            '\u{00AD}'
                | '\u{034F}'
                | '\u{115F}'
                | '\u{1160}'
                | '\u{17B4}'
                | '\u{17B5}'
                | '\u{180B}'..='\u{180F}'
                | '\u{200B}'
                | '\u{2028}'
                | '\u{2029}'
                | '\u{2060}'..='\u{2065}'
                | '\u{206A}'..='\u{206F}'
                | '\u{3164}'
                | '\u{FEFF}'
                | '\u{FFA0}'
                | '\u{FFF9}'..='\u{FFFB}'
                | '\u{13430}'..='\u{1343F}'
                | '\u{1BCA0}'..='\u{1BCA3}'
                | '\u{1D173}'..='\u{1D17A}'
                | '\u{E0000}'..='\u{E007F}'
        )
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct Entry {
    record: ProgramRecord,
    /// When the record was last replaced, on the set's own clock.
    updated: u64,
}

/// The last generation handed out by any terminal's records, so no two changes
/// anywhere share one.
static LAST_GENERATION: AtomicU64 = AtomicU64::new(0);

/// A generation no change has had before, in this process.
fn next_generation() -> u64 {
    LAST_GENERATION.fetch_add(1, Ordering::Relaxed) + 1
}

/// The records one terminal holds, at most [`MAX_RECORDS`], one per id.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ProgramStatus {
    /// Keyed by id, the root record under the empty key.
    records: BTreeMap<String, Entry>,
    clock: u64,
    reported: bool,
    generation: u64,
}

impl ProgramStatus {
    /// Whether the program sent a report that passed every check since its launch,
    /// a clear included, even when no record is left.
    pub fn has_reported(&self) -> bool {
        self.reported
    }

    /// A number that changes whenever the records or [`Self::has_reported`] do,
    /// to one no terminal's records had before; 0 before anything happened.
    pub fn generation(&self) -> u64 {
        self.generation
    }

    /// Every record, the root first, then by id.
    pub fn records(&self) -> impl Iterator<Item = &ProgramRecord> {
        self.records.values().map(|entry| &entry.record)
    }

    /// The record with this id, `None` asking for the root.
    pub fn get(&self, id: Option<&str>) -> Option<&ProgramRecord> {
        self.records
            .get(id.unwrap_or(""))
            .map(|entry| &entry.record)
    }

    /// How many records there are.
    pub fn len(&self) -> usize {
        self.records.len()
    }

    /// Whether there is no record.
    pub fn is_empty(&self) -> bool {
        self.records.is_empty()
    }

    /// The `app` of the record with this id: its own, else that of its nearest
    /// ancestor that has one, the root last.
    pub fn app_of(&self, id: Option<&str>) -> Option<&str> {
        let mut key = id.unwrap_or("");
        loop {
            if let Some(app) = self.records.get(key).and_then(|e| e.record.own_app()) {
                return Some(app);
            }
            if key.is_empty() {
                return None;
            }
            key = key.rfind('/').map_or("", |slash| &key[..slash]);
        }
    }

    pub(crate) fn apply(&mut self, report: Report) {
        let first_report = !self.reported;
        self.reported = true;
        let changed = match report {
            Report::Set(record) => self.set(record),
            Report::Clear { id: None } => self.remove_where(|_| true),
            Report::Clear { id: Some(id) } => {
                let beneath = format!("{id}/");
                self.remove_where(|key| key == id || key.starts_with(&beneath))
            }
        };
        if changed || first_report {
            self.generation = next_generation();
        }
    }

    /// A full reset (`RIS`) removes every record.
    pub(crate) fn full_reset(&mut self) {
        if self.remove_where(|_| true) {
            self.generation = next_generation();
        }
    }

    /// A new shell prompt, or the end of the process, removes the records that
    /// said working or blocked.
    pub(crate) fn end_running(&mut self) {
        let before = self.records.len();
        self.records
            .retain(|_, entry| !entry.record.state.is_running());
        if self.records.len() != before {
            self.generation = next_generation();
        }
    }

    fn set(&mut self, record: ProgramRecord) -> bool {
        self.clock += 1;
        let key = record.key().to_owned();
        if !self.records.contains_key(&key) && self.records.len() >= MAX_RECORDS {
            let oldest = self
                .records
                .iter()
                .min_by_key(|(_, entry)| entry.updated)
                .map(|(key, _)| key.clone());
            if let Some(oldest) = oldest {
                self.records.remove(&oldest);
            }
        }
        // A report equal to the record it replaces only refreshes its age.
        let changed = self
            .records
            .get(&key)
            .is_none_or(|old| old.record != record);
        let updated = self.clock;
        self.records.insert(key, Entry { record, updated });
        changed
    }

    fn remove_where(&mut self, doomed: impl Fn(&str) -> bool) -> bool {
        let before = self.records.len();
        self.records.retain(|key, _| !doomed(key));
        self.records.len() != before
    }
}

/// One terminal's records, shared by the reader thread that fills them and the
/// engine that reads them. Its lock is never held while the screen is parsed.
#[derive(Debug, Clone, Default)]
pub(crate) struct SharedProgramStatus {
    generation: Arc<AtomicU64>,
    status: Arc<Mutex<ProgramStatus>>,
}

impl SharedProgramStatus {
    pub(crate) fn update(&self, change: impl FnOnce(&mut ProgramStatus)) {
        let mut status = self.status.lock().unwrap_or_else(PoisonError::into_inner);
        change(&mut status);
        self.generation.store(status.generation, Ordering::Release);
    }

    /// A copy of the records, or `None` when their generation is still `seen`.
    pub(crate) fn changed_since(&self, seen: u64) -> Option<ProgramStatus> {
        if self.generation.load(Ordering::Acquire) == seen {
            return None;
        }
        let status = self.status.lock().unwrap_or_else(PoisonError::into_inner);
        (status.generation != seen).then(|| status.clone())
    }

    pub(crate) fn current(&self) -> ProgramStatus {
        self.status
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .clone()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The report an OSC payload carries, ended by `ESC \`.
    fn report(payload: &[u8]) -> Option<Report> {
        match signal_in_osc(payload, Terminator::St, 0) {
            Some(StatusSignal::Report(report)) => Some(report),
            _ => None,
        }
    }

    fn record(payload: &[u8]) -> ProgramRecord {
        match report(payload) {
            Some(Report::Set(record)) => record,
            other => panic!("{:?} gave {other:?}", String::from_utf8_lossy(payload)),
        }
    }

    fn b64(text: &str) -> String {
        base64::engine::general_purpose::STANDARD.encode(text)
    }

    fn status_from(payloads: &[&[u8]]) -> ProgramStatus {
        let mut status = ProgramStatus::default();
        for payload in payloads {
            if let Some(report) = report(payload) {
                status.apply(report);
            }
        }
        status
    }

    #[test]
    fn reports_real_clis_sent_are_read() {
        let claude = record(b"7501;state=idle:app=claude-code");
        assert_eq!(claude.state(), ProgramState::Idle);
        assert_eq!(claude.own_app(), Some("claude-code"));
        assert_eq!(claude.id(), None);

        let opencode = record(
            b"7501;state=working:id=ses_trial0000000000000000000001:app=opencode:title=UmVwbHkgd2l0aCBzaW5nbGUgd29yZCBvaw==",
        );
        assert_eq!(opencode.id(), Some("ses_trial0000000000000000000001"));
        assert_eq!(opencode.state(), ProgramState::Working { progress: None });
        assert_eq!(
            opencode.title().map(ReportedText::as_str),
            Some("Reply with single word ok")
        );

        let codex = record(b"7501;state=blocked:app=codex:kind=permission:id=startup/trust");
        assert_eq!(codex.id(), Some("startup/trust"));
        assert_eq!(
            codex.state(),
            ProgramState::Blocked {
                kind: Some(BlockedKind::Permission),
                progress: None
            }
        );
        assert_eq!(
            report(b"7501;state=clear:id=startup/trust"),
            Some(Report::Clear {
                id: Some("startup/trust".to_string())
            })
        );
        assert_eq!(
            report(b"7501;state=clear"),
            Some(Report::Clear { id: None })
        );

        let spec = record(
            b"7501;state=blocked:kind=permission:app=terraform:msg=QXBwbHkgMyB0byBhZGQsIDEgdG8gY2hhbmdlLCAwIHRvIGRlc3Ryb3k/",
        );
        assert_eq!(
            spec.msg().map(ReportedText::as_str),
            Some("Apply 3 to add, 1 to change, 0 to destroy?")
        );
    }

    #[test]
    fn malformed_pairs_and_unknown_keys_are_skipped_and_the_rest_is_read() {
        let read = record(
            b"7501; state = done :novalue:=x:Bad=1:app=a b:future=1:msg=bad;byte: app = cargo ",
        );
        assert_eq!(read.state(), ProgramState::Done);
        assert_eq!(read.own_app(), Some("cargo"));
        assert_eq!(read.msg(), None);
    }

    #[test]
    fn the_last_value_of_a_repeated_key_wins() {
        let read = record(b"7501;state=working:app=one:state=error:app=two");
        assert_eq!(read.state(), ProgramState::Error);
        assert_eq!(read.own_app(), Some("two"));
    }

    #[test]
    fn a_report_without_a_known_state_is_dropped() {
        assert_eq!(report(b"7501;app=cargo"), None);
        assert_eq!(report(b"7501;state=sleeping:app=cargo"), None);
        assert_eq!(report(b"7501;state=IDLE"), None);
    }

    #[test]
    fn kind_and_progress_count_only_where_they_mean_something() {
        assert_eq!(
            record(b"7501;state=working:kind=auth:progress=40").state(),
            ProgramState::Working { progress: Some(40) }
        );
        assert_eq!(
            record(b"7501;state=blocked:kind=coffee:progress=100").state(),
            ProgramState::Blocked {
                kind: None,
                progress: Some(100)
            }
        );
        for bad in ["101", "-1", "4.5", "", "1000", "+5"] {
            let payload = format!("7501;state=working:progress={bad}");
            assert_eq!(
                record(payload.as_bytes()).state(),
                ProgramState::Working { progress: None },
                "{bad}"
            );
        }
        assert_eq!(
            record(b"7501;state=done:progress=50:kind=auth").state(),
            ProgramState::Done
        );
    }

    #[test]
    fn an_app_outside_its_character_set_is_absent_and_a_long_one_drops_the_report() {
        assert_eq!(record(b"7501;state=idle:app=a/b").own_app(), None);
        assert_eq!(record(b"7501;state=idle:app=").own_app(), None);
        let longest = format!("7501;state=idle:app={}", "a".repeat(32));
        assert!(record(longest.as_bytes()).own_app().is_some());
        let too_long = format!("7501;state=idle:app={}", "a".repeat(33));
        assert_eq!(report(too_long.as_bytes()), None);
    }

    #[test]
    fn an_id_outside_the_grammar_or_its_limits_drops_the_report() {
        let segment = "s".repeat(32);
        let eight = ["a"; 8].join("/");
        assert!(report(format!("7501;state=idle:id={segment}").as_bytes()).is_some());
        assert!(report(format!("7501;state=idle:id={eight}").as_bytes()).is_some());
        let too_deep = ["a"; 9].join("/");
        let too_long = [segment.as_str(); 4].join("/") + "/x";
        for id in [
            format!("{segment}s"),
            too_deep,
            too_long,
            "a//b".into(),
            "/a".into(),
            "a/".into(),
            "a,b".into(),
            "a=b".into(),
            String::new(),
        ] {
            assert_eq!(
                report(format!("7501;state=idle:id={id}").as_bytes()),
                None,
                "{id}"
            );
            assert_eq!(
                report(format!("7501;state=clear:id={id}").as_bytes()),
                None,
                "{id}"
            );
        }
    }

    #[test]
    fn a_key_past_its_limit_drops_the_report() {
        assert!(report(b"7501;state=idle:abcdefghijklmnop=1").is_some());
        assert_eq!(report(b"7501;state=idle:abcdefghijklmnopq=1"), None);
    }

    #[test]
    fn the_whole_sequence_is_limited_to_its_size() {
        // ESC ] and ESC \ around the payload make the sequence four bytes longer.
        let fill = |len: usize| {
            let mut payload = b"7501;state=idle:pad=".to_vec();
            payload.resize(len - 4, b'x');
            payload
        };
        assert!(report(&fill(MAX_SEQUENCE_LEN)).is_some());
        assert_eq!(report(&fill(MAX_SEQUENCE_LEN + 1)), None);
        let bel_ended = |payload: &[u8]| signal_in_osc(payload, Terminator::Bel, 0);
        assert!(bel_ended(&fill(MAX_SEQUENCE_LEN + 1)).is_some());
    }

    #[test]
    fn text_past_its_limits_drops_the_report() {
        let msg = |text: &str| format!("7501;state=idle:msg={}", b64(text));
        assert!(report(msg(&"m".repeat(MAX_MSG_DECODED)).as_bytes()).is_some());
        // 2049 bytes encode to exactly the encoded limit, so the decoded limit decides.
        let over = msg(&"m".repeat(MAX_MSG_DECODED + 1));
        assert_eq!(over.len() - "7501;state=idle:msg=".len(), MAX_MSG_ENCODED);
        assert_eq!(report(over.as_bytes()), None);
        let padded = format!("7501;state=idle:msg={}", "A".repeat(MAX_MSG_ENCODED + 1));
        assert_eq!(report(padded.as_bytes()), None);

        let title = |text: &str| format!("7501;state=idle:title={}", b64(text));
        assert!(report(title(&"t".repeat(MAX_TITLE_DECODED)).as_bytes()).is_some());
        assert_eq!(
            report(title(&"t".repeat(MAX_TITLE_DECODED + 1)).as_bytes()),
            None
        );
    }

    #[test]
    fn base64_must_decode_to_text_without_control_characters() {
        assert_eq!(
            record(b"7501;state=idle:msg=aGk")
                .msg()
                .map(ReportedText::as_str),
            Some("hi"),
            "padding is optional"
        );
        assert_eq!(report(b"7501;state=idle:msg=a-b_"), None);
        assert_eq!(report(b"7501;state=idle:msg=QQ=QQ"), None);
        let invalid_utf8 = base64::engine::general_purpose::STANDARD.encode([0xff, 0xfe]);
        assert_eq!(
            report(format!("7501;state=idle:msg={invalid_utf8}").as_bytes()),
            None
        );
        for control in ["a\nb", "tab\there", "del\u{7f}", "c1\u{85}", "nul\0"] {
            for key in ["msg", "title"] {
                let payload = format!("7501;state=idle:{key}={}", b64(control));
                assert_eq!(report(payload.as_bytes()), None, "{key} {control:?}");
            }
        }
    }

    #[test]
    fn a_bad_value_anywhere_drops_the_report_even_when_a_later_one_wins() {
        let payload = format!("7501;state=idle:msg={}:msg={}", b64("a\nb"), b64("fine"));
        assert_eq!(report(payload.as_bytes()), None);
    }

    #[test]
    fn direction_overrides_and_invisible_characters_are_taken_out_of_the_text() {
        let shown = "Fix login \u{202E}exe.txt\u{202C}\u{200B}\u{2066}x\u{2069}\u{FEFF}\u{E0041}";
        let read = record(format!("7501;state=idle:msg={0}:title={0}", b64(shown)).as_bytes());
        assert_eq!(
            read.msg().map(ReportedText::as_str),
            Some("Fix login exe.txtx")
        );
        assert_eq!(
            read.title().map(ReportedText::as_str),
            Some("Fix login exe.txtx")
        );
        let family = "\u{1F468}\u{200D}\u{1F469}\u{200D}\u{1F467} \u{0645}\u{0640}\u{200C}";
        let kept = record(format!("7501;state=idle:msg={}", b64(family)).as_bytes());
        assert_eq!(kept.msg().map(ReportedText::as_str), Some(family));
        let nothing_left = record(format!("7501;state=idle:msg={}", b64("\u{202E}")).as_bytes());
        assert_eq!(nothing_left.msg(), None);
    }

    #[test]
    fn reported_text_never_shows_in_debug_output() {
        let read = record(format!("7501;state=idle:msg={}", b64("secret plan")).as_bytes());
        let mut status = ProgramStatus::default();
        status.apply(Report::Set(read.clone()));
        for shown in [format!("{read:?}"), format!("{status:?}")] {
            assert!(!shown.contains("secret"), "{shown}");
        }
    }

    #[test]
    fn the_support_question_and_its_answer_end_alike() {
        assert_eq!(
            signal_in_osc(b"7501;?", Terminator::Bel, 9),
            Some(StatusSignal::SupportQuestion {
                ends_at: 9,
                terminator: Terminator::Bel
            })
        );
        assert_eq!(
            support_reply(Terminator::Bel),
            b"\x1b]7501;?:states=idle,working,done,blocked,error:kinds=permission,question,auth\x07"
        );
        assert_eq!(
            support_reply(Terminator::St),
            b"\x1b]7501;?:states=idle,working,done,blocked,error:kinds=permission,question,auth\x1b\\"
        );
        assert_eq!(signal_in_osc(b"7501; ?", Terminator::Bel, 0), None);
    }

    #[test]
    fn only_a_prompt_start_mark_is_a_prompt_start() {
        for payload in [&b"133;A"[..], b"133;A;cl=m;aid=7"] {
            assert_eq!(
                signal_in_osc(payload, Terminator::Bel, 0),
                Some(StatusSignal::PromptStart)
            );
        }
        for payload in [&b"133;B"[..], b"133;AB", b"133;D;0", b"1337;A"] {
            assert_eq!(signal_in_osc(payload, Terminator::Bel, 0), None);
        }
    }

    #[test]
    fn each_report_replaces_its_record_whole() {
        let status = status_from(&[
            b"7501;state=working:app=brew:msg=SW5zdGFsbGluZyB1cGRhdGVz",
            b"7501;state=done",
        ]);
        assert_eq!(status.len(), 1);
        let root = status.get(None).expect("the root record");
        assert_eq!(root.state(), ProgramState::Done);
        assert_eq!((root.own_app(), root.msg()), (None, None));
    }

    #[test]
    fn a_dropped_report_changes_nothing() {
        let before = status_from(&[b"7501;state=working:app=brew"]);
        let mut after = before.clone();
        for bad in [
            &b"7501;state=idle:msg=QQ=QQ"[..],
            b"7501;state=nap",
            b"7501;state=clear:id=a//b",
        ] {
            if let Some(report) = report(bad) {
                after.apply(report);
            }
        }
        assert_eq!(after, before);
    }

    #[test]
    fn clear_removes_a_record_and_everything_beneath_it() {
        let mut status = status_from(&[
            b"7501;state=idle",
            b"7501;state=working:id=build",
            b"7501;state=working:id=build/test",
            b"7501;state=working:id=build/test/unit",
            b"7501;state=working:id=builder",
        ]);
        status.apply(report(b"7501;state=clear:id=build").expect("a clear"));
        let left: Vec<_> = status.records().map(ProgramRecord::id).collect();
        assert_eq!(left, vec![None, Some("builder")]);
        status.apply(report(b"7501;state=clear").expect("a clear"));
        assert!(status.is_empty());
    }

    #[test]
    fn a_record_takes_its_app_from_its_nearest_ancestor_that_has_one() {
        let status = status_from(&[
            b"7501;state=working:app=deploy",
            b"7501;state=working:id=eu",
            b"7501;state=working:id=eu/west:app=terraform",
            b"7501;state=blocked:id=eu/west/db/primary",
            b"7501;state=working:id=us/east",
        ]);
        assert_eq!(status.app_of(Some("eu/west/db/primary")), Some("terraform"));
        assert_eq!(status.app_of(Some("eu")), Some("deploy"));
        assert_eq!(status.app_of(Some("us/east")), Some("deploy"));
        let orphan = status_from(&[b"7501;state=working:id=a/b", b"7501;state=idle:id=a:app=x"]);
        assert_eq!(orphan.app_of(Some("a/b")), Some("x"));
        assert_eq!(orphan.app_of(None), None);
    }

    #[test]
    fn past_the_cap_the_record_updated_least_recently_goes() {
        let mut status = ProgramStatus::default();
        let set = |status: &mut ProgramStatus, id: usize| {
            let payload = format!("7501;state=working:id=r{id}");
            status.apply(report(payload.as_bytes()).expect("a report"));
        };
        for id in 0..MAX_RECORDS {
            set(&mut status, id);
        }
        set(&mut status, 0);
        set(&mut status, MAX_RECORDS);
        assert_eq!(status.len(), MAX_RECORDS);
        assert!(status.get(Some("r0")).is_some(), "r0 was refreshed");
        assert!(
            status.get(Some("r1")).is_none(),
            "r1 is the least recently updated"
        );
        assert!(status.get(Some(&format!("r{MAX_RECORDS}"))).is_some());
    }

    #[test]
    fn a_full_reset_empties_the_set_and_a_prompt_ends_only_running_records() {
        let mut status = status_from(&[
            b"7501;state=idle",
            b"7501;state=working:id=w",
            b"7501;state=blocked:id=b",
            b"7501;state=done:id=d",
            b"7501;state=error:id=e",
        ]);
        status.end_running();
        let left: Vec<_> = status.records().map(ProgramRecord::id).collect();
        assert_eq!(left, vec![None, Some("d"), Some("e")]);
        status.full_reset();
        assert!(status.is_empty());
        assert!(
            status.has_reported(),
            "a reset does not undo that the program spoke"
        );
    }

    #[test]
    fn the_generation_moves_exactly_when_something_a_reader_sees_changes() {
        let mut status = ProgramStatus::default();
        assert_eq!((status.generation(), status.has_reported()), (0, false));
        status.full_reset();
        status.end_running();
        assert_eq!(status.generation(), 0);
        status.apply(Report::Clear { id: None });
        let first = status.generation();
        assert!(first != 0 && status.has_reported());
        status.apply(Report::Clear { id: None });
        assert_eq!(status.generation(), first);
        let idle = || report(b"7501;state=idle").expect("a report");
        status.apply(idle());
        let second = status.generation();
        assert_ne!(second, first);
        status.apply(idle());
        assert_eq!(status.generation(), second);
    }

    #[test]
    fn a_generation_is_never_repeated_by_another_launch() {
        let idle = || report(b"7501;state=idle").expect("a report");
        let mut first = ProgramStatus::default();
        first.apply(idle());
        let mut next = ProgramStatus::default();
        next.apply(idle());
        assert_ne!(first.generation(), next.generation());
        assert_ne!(next.generation(), 0);
    }

    #[test]
    fn an_over_long_id_drops_the_report_even_when_a_later_id_is_fine() {
        let long_segment = "s".repeat(MAX_SEGMENT_LEN + 1);
        let too_deep = ["a"; MAX_ID_DEPTH + 1].join("/");
        let too_long = [&*"s".repeat(MAX_SEGMENT_LEN); 4].join("/") + "/x";
        for bad in [long_segment, too_deep, too_long] {
            let payload = format!("7501;state=idle:id={bad}:id=fine");
            assert_eq!(report(payload.as_bytes()), None, "{bad}");
        }
        let malformed_then_fine = record(b"7501;state=idle:id=a,b:id=fine");
        assert_eq!(malformed_then_fine.id(), Some("fine"));
    }

    #[test]
    fn shorthand_format_controls_and_egyptian_format_controls_are_taken_out() {
        let shown = "a\u{1BCA0}b\u{1BCA3}c\u{13430}d\u{1343F}e";
        let read = record(format!("7501;state=idle:msg={}", b64(shown)).as_bytes());
        assert_eq!(read.msg().map(ReportedText::as_str), Some("abcde"));
    }

    #[test]
    fn a_shared_set_copies_only_after_a_change() {
        let shared = SharedProgramStatus::default();
        assert_eq!(shared.changed_since(0), None);
        shared.update(|status| status.apply(report(b"7501;state=idle").expect("a report")));
        let copy = shared.changed_since(0).expect("a change");
        assert_eq!(copy.len(), 1);
        assert_eq!(shared.changed_since(copy.generation()), None);
        assert_eq!(shared.current(), copy);
    }
}
