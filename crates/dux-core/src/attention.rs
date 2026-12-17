//! Pure, PTY-independent scanner for the "needs attention" and progress signals
//! that agent CLIs embed in their raw terminal output.
//!
//! The terminal emulator consumes `OSC 9`, `OSC 777` and `OSC 9;4` without
//! raising an event, so scanning the raw byte stream just before the emulator is
//! the only way to see them. The bell is scanned here too rather than taken from
//! [`alacritty_terminal::event::Event::Bell`], so one mechanism produces every
//! signal and none double-fires.
//!
//! The module depends on no PTY, terminal, or engine type. It is a streaming
//! state machine that recognises:
//!
//! - A bare `BEL` (`0x07`) outside any escape sequence: [`AttentionEvent::Bell`].
//!   A `BEL` ending an OSC, or inside a DCS/tmux envelope, is structural and never
//!   a ding.
//! - `ESC ] 9 ; <message>` and `ESC ] 777 ; notify ; ...`, ended by `BEL` or
//!   `ESC \`: [`AttentionEvent::Notify`].
//! - `ESC ] 9 ; 4 ; <state> ; <pct>`, ended likewise: [`AttentionEvent::Progress`],
//!   never attention. States 1 and 3 mean busy; 0 and every other state mean idle.
//!   `<state>` must be a 1-2 character ASCII-digit token or the whole sequence is a
//!   Notify; a notification body that begins `4;<one-or-two-digits>` is read as
//!   progress, an ambiguity inherent to the shared OSC 9 prefix.
//! - For a launch whose conversation dux tracks, a conversation report: an `OSC 0`, `1`
//!   or `2` text starting `DUX1 `, or a report of the launch's CLI's own, in the `OSC`
//!   it reports in or in an `OSC 0` or `2` title.
//! - For an agent's terminal, what changes its program status records: an `OSC 7501`
//!   report or support question, a full reset (`ESC c`) and a prompt start
//!   (`OSC 133 ; A`), in the order they arrived; see [`crate::program_status`].
//! - tmux passthrough, `ESC P tmux ; <payload with every ESC doubled> ESC \`:
//!   unwrapped, and the inner content scanned.
//! - A sequence split across reads: the unterminated tail is carried to the next
//!   [`AttentionScanner::scan`] call, bounded by [`MAX_CARRY`], and the terminator
//!   search resumes where it left off.
//!
//! # Trust boundary
//!
//! These signals are read from whatever the agent writes to its terminal, so any
//! content the agent displays (a file it `cat`s, a tool's output) containing these
//! escape codes can forge or mask a signal. A real terminal would pop the same
//! desktop notification for the same bytes. The attention config switches and the
//! engine's short progress-authority window bound the effect.

use crate::known_cli::KnownCli;

const ESC: u8 = 0x1b;
const BEL: u8 = 0x07;

/// Most bytes retained across chunks while a sequence completes; a longer partial
/// is dropped so an endless unterminated OSC cannot grow the carry. Real
/// sequences are far shorter.
const MAX_CARRY: usize = 4096;

/// Most bytes retained for a report in the `OSC` its CLI reports in, which may carry
/// every one of the CLI's own flags.
const MAX_REPORT_CARRY: usize = 64 * 1024;

/// What a DCS payload starts with when it is a tmux envelope.
const TMUX_PREFIX: &[u8] = b"tmux;";

/// How a tmux envelope starts when it carries an `OSC 7501`.
const TMUX_STATUS_START: &[u8] = b"\x1bPtmux;\x1b\x1b]7501;";

/// Most bytes retained for an `OSC 7501` in a tmux envelope: the longest sequence
/// the protocol allows, plus `ESC P tmux ;`, the two ESCs doubled and `ESC \`.
const MAX_TMUX_STATUS_CARRY: usize = crate::program_status::MAX_SEQUENCE_LEN + 11;

/// A signal extracted from an agent's raw output stream.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum AttentionEvent {
    /// A bare terminal bell (`0x07`) outside any escape sequence: the classic
    /// ding, config-gated by `attention_on_bell`. The only bell path (the
    /// emulator's own `Event::Bell` is not handled, see `EventProxy::send_event`),
    /// so one ding cannot arm it twice.
    Bell,
    /// An `OSC 9` / `OSC 777` desktop-notification style sequence: the agent is
    /// asking for the user's attention (permission prompt, finished turn, ...).
    Notify,
    /// An `OSC 9;4` progress report. `working` is `true` while the agent reports
    /// itself busy (states 1 and 3) and `false` when it reports done/idle (state 0
    /// or any other). Feeds the "working" indicator, never an attention request.
    Progress { working: bool },
}

/// The class of a captured passthrough sequence, so the engine can gate each kind
/// independently (clipboard writes are forwarded more conservatively than
/// notifications).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum CapturedKind {
    /// An `OSC 9` / `OSC 777` desktop notification.
    Notify,
    /// An `OSC 99` kitty-notification-protocol sequence (any part, including `d=0`
    /// continuations and `p=close`, so a multi-part notification stays intact).
    KittyNotify,
    /// An `OSC 9;4` progress report.
    Progress,
    /// An `OSC 52` clipboard SET (never a `?` read).
    ClipboardSet,
}

/// A whitelisted escape sequence captured in canonical `ESC ] … ESC \` form for
/// replay to the host terminal; unlike [`AttentionEvent`], which drives dux's own
/// attention chrome.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct CapturedSeq {
    pub kind: CapturedKind,
    pub bytes: Vec<u8>,
}

/// The kind of sequence the scanner is mid-way through at a chunk boundary, so
/// the resume offset is only reapplied when the next chunk re-derives the same
/// kind.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum CarryKind {
    /// `ESC ]` operating-system-command.
    Osc,
    /// `ESC P` device-control string (the tmux passthrough envelope).
    Dcs,
}

/// The resume state for a carried, still-incomplete leading sequence: its kind and
/// how many payload bytes (after the two-byte `ESC <kind>` header) were already
/// searched for a terminator.
#[derive(Debug, Clone, Copy)]
struct CarryResume {
    kind: CarryKind,
    /// Payload-relative offset (bytes after `ESC <kind>`) already scanned.
    searched: usize,
}

/// The result of searching a payload for its terminator.
enum TermScan {
    /// Terminator found: `payload_len` bytes precede it, and it is `term_len`
    /// bytes long.
    Found { payload_len: usize, term_len: usize },
    /// No terminator yet. `safe_offset` is the payload-relative index a future
    /// search can resume from, never past a trailing lone `ESC`, which may still
    /// become `ESC \`.
    Incomplete { safe_offset: usize },
}

/// Streaming scanner, one per PTY reader loop, fed every chunk of raw output in
/// order. It carries an unterminated trailing sequence across calls.
#[derive(Default)]
pub(crate) struct AttentionScanner {
    /// The tail of the previous chunk that ended in the middle of an escape
    /// sequence, prepended to the next chunk. Bounded by [`MAX_CARRY`].
    carry: Vec<u8>,
    /// Where the terminator search for the carried leading sequence left off, so
    /// a slow-dripping sequence is scanned once. `None` when there is no carry, or
    /// when only a lone `ESC` (kind not yet known) is carried.
    resume: Option<CarryResume>,
    /// How many runaway (over-[`MAX_CARRY`]) partial sequences have been dropped;
    /// the reader loop reads this to log a drop.
    overflow_drops: u64,
    /// The CLI whose conversation reports this run reads: only a launch whose
    /// conversation dux tracks has one.
    reports_of: Option<KnownCli>,
    /// The reports found and not yet taken: the text of each `OSC` that was one.
    reports: Vec<Vec<u8>>,
    /// Whether this run's program status signals are read.
    reads_status: bool,
    /// The program status signals found and not yet taken, in arrival order.
    status: Vec<crate::program_status::StatusSignal>,
}

impl AttentionScanner {
    pub(crate) fn new() -> Self {
        Self::default()
    }

    /// A scanner that also reads the conversation reports of a launch of `cli`, plain
    /// or inside a tmux envelope.
    pub(crate) fn reading_reports(cli: KnownCli) -> Self {
        Self {
            reports_of: Some(cli),
            ..Self::default()
        }
    }

    /// The payloads of the conversation reports found since the last call, in
    /// the order they arrived.
    pub(crate) fn take_reports(&mut self) -> Vec<Vec<u8>> {
        std::mem::take(&mut self.reports)
    }

    /// This scanner, also reading program status signals.
    pub(crate) fn reading_status(mut self) -> Self {
        self.reads_status = true;
        self
    }

    /// The program status signals found since the last call, in the order they
    /// arrived. A support question's `ends_at` is an offset in the chunk last scanned.
    pub(crate) fn take_status(&mut self) -> Vec<crate::program_status::StatusSignal> {
        std::mem::take(&mut self.status)
    }

    /// Scan the next chunk of raw output and return every complete signal found.
    /// Any trailing partial sequence is carried to the next call.
    #[cfg(test)]
    pub(crate) fn scan(&mut self, data: &[u8]) -> Vec<AttentionEvent> {
        self.scan_full(data, None)
    }

    /// Like [`AttentionScanner::scan`], but additionally appends every whitelisted
    /// passthrough sequence (in canonical form) to `capture` when it is `Some`.
    /// The `capture = None` path is byte-for-byte identical to `scan`.
    pub(crate) fn scan_full(
        &mut self,
        data: &[u8],
        capture: Option<&mut Vec<CapturedSeq>>,
    ) -> Vec<AttentionEvent> {
        let mut events = Vec::new();

        let mut buf = std::mem::take(&mut self.carry);
        let resume = self.resume.take();
        let carried = buf.len();
        buf.extend_from_slice(data);

        let reports = self.reports_of.map(|cli| Reports {
            cli,
            found: &mut self.reports,
        });
        let found_before = self.status.len();
        let status = self.reads_status.then_some(&mut self.status);
        let (consumed, carry_state) = scan_buf(&buf, &mut events, resume, capture, reports, status);
        for signal in &mut self.status[found_before..] {
            if let crate::program_status::StatusSignal::SupportQuestion { ends_at, .. } = signal {
                *ends_at = ends_at.saturating_sub(carried);
            }
        }
        let tail = &buf[consumed..];

        // Retain the unconsumed tail as the new carry unless it passed the cap (a
        // runaway unterminated sequence): drop it; the next real `ESC` resyncs.
        let limit = if self
            .reports_of
            .is_some_and(|cli| starts_a_report(tail, cli))
        {
            MAX_REPORT_CARRY
        } else if self.reads_status && tail.starts_with(TMUX_STATUS_START) {
            MAX_TMUX_STATUS_CARRY
        } else {
            MAX_CARRY
        };
        if tail.len() <= limit {
            self.carry.clear();
            self.carry.extend_from_slice(tail);
            self.resume = carry_state;
        } else {
            self.carry.clear();
            self.resume = None;
            self.overflow_drops = self.overflow_drops.saturating_add(1);
        }

        events
    }

    /// Runaway partial sequences dropped so far; the reader loop compares it across
    /// calls to log a drop, since the scanner itself never logs.
    pub(crate) fn overflow_drops(&self) -> u64 {
        self.overflow_drops
    }
}

/// Scan `buf` for complete events. `resume`, when present, describes an incomplete
/// sequence carried from the previous call that begins at index 0 of `buf`.
/// Returns the bytes consumed from the front and, if the tail is an incomplete
/// sequence, the resume state for it.
fn scan_buf(
    buf: &[u8],
    events: &mut Vec<AttentionEvent>,
    resume: Option<CarryResume>,
    mut capture: Option<&mut Vec<CapturedSeq>>,
    mut reports: Option<Reports<'_>>,
    mut status: Option<&mut Vec<crate::program_status::StatusSignal>>,
) -> (usize, Option<CarryResume>) {
    let mut i = 0;
    while i < buf.len() {
        // A bare BEL outside any sequence is the classic ding; a BEL ending an OSC
        // or inside a DCS payload is consumed with its sequence and never gets here.
        if buf[i] == BEL {
            events.push(AttentionEvent::Bell);
            i += 1;
            continue;
        }
        if buf[i] != ESC {
            i += 1;
            continue;
        }
        let Some(&kind) = buf.get(i + 1) else {
            return (i, None); // incomplete lone ESC: carry, kind unknown.
        };
        match kind {
            b']' => {
                let start = resume_offset(resume, CarryKind::Osc, i);
                match find_osc_terminator(&buf[i + 2..], start) {
                    TermScan::Found {
                        payload_len,
                        term_len,
                    } => {
                        let payload = &buf[i + 2..i + 2 + payload_len];
                        if let Some(reports) = reports.as_mut()
                            && let Some(report) = report_in_osc(payload, reports.cli)
                        {
                            reports.found.push(report.to_vec());
                        }
                        if let Some(ev) = classify_osc(payload) {
                            events.push(ev);
                        }
                        if let Some(cap) = capture.as_deref_mut()
                            && let Some(seq) = capture_osc(payload)
                        {
                            cap.push(seq);
                        }
                        i += 2 + payload_len + term_len;
                        if let Some(found) = status.as_deref_mut() {
                            found.extend(status_in_osc(payload, term_len, i));
                        }
                    }
                    TermScan::Incomplete { safe_offset } => {
                        return (
                            i,
                            Some(CarryResume {
                                kind: CarryKind::Osc,
                                searched: safe_offset,
                            }),
                        );
                    }
                }
            }
            b'P' => {
                let start = resume_offset(resume, CarryKind::Dcs, i);
                match find_st(&buf[i + 2..], start) {
                    TermScan::Found {
                        payload_len: inner_len,
                        term_len,
                    } => {
                        let inner = &buf[i + 2..i + 2 + inner_len];
                        if let Some(unwrapped) = tmux_unwrap(inner) {
                            // The unwrapped payload is complete (bounded by the DCS
                            // terminator), so scan it fully and ignore its carry. Capture
                            // from the unwrapped bytes: what is recorded is canonical, and
                            // dux re-wraps on forward.
                            let mut nested = status.as_ref().map(|_| Vec::new());
                            scan_buf(
                                &unwrapped,
                                events,
                                None,
                                capture.as_deref_mut(),
                                reports.as_mut().map(Reports::reborrow),
                                nested.as_mut(),
                            );
                            if let Some(found) = status.as_deref_mut() {
                                found.extend(from_envelope(nested, inner, i));
                            }
                        }
                        i += 2 + inner_len + term_len;
                    }
                    TermScan::Incomplete { safe_offset } => {
                        return (
                            i,
                            Some(CarryResume {
                                kind: CarryKind::Dcs,
                                searched: safe_offset,
                            }),
                        );
                    }
                }
            }
            b'c' => {
                if let Some(found) = status.as_deref_mut() {
                    found.push(crate::program_status::StatusSignal::FullReset);
                }
                i += 2;
            }
            // Any other escape sequence is irrelevant: skip the ESC and resync on
            // the next byte.
            _ => i += 1,
        }
    }
    (buf.len(), None)
}

/// The program status signal an OSC carries, given its terminator's length and
/// where the sequence ends.
fn status_in_osc(
    payload: &[u8],
    term_len: usize,
    ends_at: usize,
) -> Option<crate::program_status::StatusSignal> {
    use crate::program_status::Terminator;
    let terminator = if term_len == 1 {
        Terminator::Bel
    } else {
        Terminator::St
    };
    crate::program_status::signal_in_osc(payload, terminator, ends_at)
}

/// The status signals found in the unwrapped payload of the tmux envelope
/// `inner`, whose DCS starts at `dcs_at`. The emulator acts on the doubled
/// escapes too: it answers a wrapped query and resets on a wrapped `ESC c`. So
/// every signal counts, and a support question ends where its wrapped bytes end.
fn from_envelope(
    nested: Option<Vec<crate::program_status::StatusSignal>>,
    inner: &[u8],
    dcs_at: usize,
) -> impl Iterator<Item = crate::program_status::StatusSignal> {
    use crate::program_status::StatusSignal;
    let wrapped = &inner[TMUX_PREFIX.len()..];
    let wrapped_at = dcs_at + 2 + TMUX_PREFIX.len();
    nested
        .into_iter()
        .flatten()
        .map(move |signal| match signal {
            StatusSignal::SupportQuestion {
                ends_at,
                terminator,
            } => StatusSignal::SupportQuestion {
                ends_at: wrapped_at + wrapped_len_of(wrapped, ends_at),
                terminator,
            },
            other => other,
        })
}

/// How many bytes of `wrapped` hold its first `unwrapped` bytes once every
/// doubled ESC is read as one, as [`tmux_unwrap`] reads them.
fn wrapped_len_of(wrapped: &[u8], unwrapped: usize) -> usize {
    let (mut j, mut taken) = (0, 0);
    while taken < unwrapped && j < wrapped.len() {
        j += if wrapped[j] == ESC && wrapped.get(j + 1) == Some(&ESC) {
            2
        } else {
            1
        };
        taken += 1;
    }
    j
}

/// Where a scan puts the conversation reports of a launch of `cli`.
struct Reports<'a> {
    cli: KnownCli,
    found: &'a mut Vec<Vec<u8>>,
}

impl Reports<'_> {
    /// The same place, for a scan inside this one.
    fn reborrow(&mut self) -> Reports<'_> {
        Reports {
            cli: self.cli,
            found: self.found,
        }
    }
}

/// The conversation report of a launch of `cli` an OSC payload carries: the text of the `OSC`
/// `cli` reports in, or of a title or icon name that is a signed line or a title of `cli`'s
/// own, read now as the CLI may overwrite it.
fn report_in_osc(payload: &[u8], cli: KnownCli) -> Option<&[u8]> {
    let (cmd, text) = split_once(payload, b';');
    let text = text?;
    let own_osc = cli
        .report_osc()
        .is_some_and(|number| cmd == number.as_bytes());
    let signed = matches!(cmd, b"0" | b"1" | b"2")
        && text.starts_with(crate::conversation::report::SIGNED_LINE_PREFIX.as_bytes());
    let own_title = matches!(cmd, b"0" | b"2") && cli.is_report_title(text);
    (own_osc || signed || own_title).then_some(text)
}

/// Whether a carried tail is the start of a report in the `OSC` `cli` reports in, plain or in
/// a tmux envelope, so it may grow past [`MAX_CARRY`].
fn starts_a_report(tail: &[u8], cli: KnownCli) -> bool {
    let Some(number) = cli.report_osc() else {
        return false;
    };
    let starts = |rest: &[u8]| {
        rest.strip_prefix(number.as_bytes())
            .is_some_and(|rest| rest.starts_with(b";"))
    };
    tail.strip_prefix(b"\x1b]").is_some_and(starts)
        || tail
            .strip_prefix(b"\x1bPtmux;\x1b\x1b]")
            .is_some_and(starts)
}

/// Where to resume the terminator search for the sequence at `esc_index`: the
/// carried resume state applies only to the leading sequence, and only when its
/// kind matches; otherwise 0.
fn resume_offset(resume: Option<CarryResume>, kind: CarryKind, esc_index: usize) -> usize {
    match resume {
        Some(r) if esc_index == 0 && r.kind == kind => r.searched,
        _ => 0,
    }
}

/// Locate the terminator of an OSC sequence (`BEL` or `ESC \`) within `s`, starting
/// the search at payload-relative index `start` (bytes before `start` were already
/// searched on an earlier call and contained no terminator).
fn find_osc_terminator(s: &[u8], start: usize) -> TermScan {
    let mut j = start.min(s.len());
    while j < s.len() {
        match s[j] {
            BEL => {
                return TermScan::Found {
                    payload_len: j,
                    term_len: 1,
                };
            }
            ESC => match s.get(j + 1) {
                Some(b'\\') => {
                    return TermScan::Found {
                        payload_len: j,
                        term_len: 2,
                    };
                }
                Some(_) => j += 1, // stray ESC inside the payload; skip it.
                // ESC at the very end: resume from it next time, since it may
                // still become `ESC \`.
                None => return TermScan::Incomplete { safe_offset: j },
            },
            _ => j += 1,
        }
    }
    TermScan::Incomplete {
        safe_offset: s.len(),
    }
}

/// Locate a String Terminator (`ESC \`) within `s`, for the DCS/tmux envelope;
/// resumes from `start` like [`find_osc_terminator`]. In a tmux passthrough every
/// payload ESC is doubled, so a doubled ESC is one escaped byte there and not in
/// any other DCS.
fn find_st(s: &[u8], start: usize) -> TermScan {
    let tmux = s.starts_with(b"tmux;");
    let mut j = start.min(s.len());
    while j < s.len() {
        if s[j] == ESC {
            match s.get(j + 1) {
                Some(b'\\') => {
                    return TermScan::Found {
                        payload_len: j,
                        term_len: 2,
                    };
                }
                // A doubled ESC is one escaped byte of a tmux payload: the pair is
                // stepped over whole, so its second ESC cannot open the terminator.
                Some(&ESC) if tmux => j += 2,
                Some(_) => j += 1,
                None => return TermScan::Incomplete { safe_offset: j },
            }
        } else {
            j += 1;
        }
    }
    TermScan::Incomplete {
        safe_offset: s.len(),
    }
}

/// Unwrap a tmux passthrough envelope. `inner` is the DCS content between `ESC P`
/// and the terminating `ESC \`: `tmux;<payload>` with every payload `ESC` doubled.
/// Strips the prefix and un-doubles the escapes; `None` when `inner` is not a tmux
/// passthrough.
fn tmux_unwrap(inner: &[u8]) -> Option<Vec<u8>> {
    let payload = inner.strip_prefix(TMUX_PREFIX)?;
    let mut out = Vec::with_capacity(payload.len());
    let mut j = 0;
    while j < payload.len() {
        if payload[j] == ESC && payload.get(j + 1) == Some(&ESC) {
            out.push(ESC);
            j += 2;
        } else {
            out.push(payload[j]);
            j += 1;
        }
    }
    Some(out)
}

/// Classify an OSC payload (the bytes between `ESC ]` and its terminator).
fn classify_osc(payload: &[u8]) -> Option<AttentionEvent> {
    let (cmd, rest) = split_once(payload, b';');
    match cmd {
        b"9" => {
            let rest = rest?; // bare "9" with no message: nothing to do.
            let (first, prog_rest) = split_once(rest, b';');
            if first == b"4" {
                // OSC 9;4 ConEmu progress shares the OSC 9 prefix with plain
                // notifications: it is progress only when the state field is a short
                // ASCII-digit token; otherwise (a body that merely starts `4;`, or a
                // bare `9;4`) it is a notification.
                match prog_rest.map(|r| split_once(r, b';').0) {
                    Some(state) if is_progress_state(state) => {
                        let working = state == b"1" || state == b"3";
                        Some(AttentionEvent::Progress { working })
                    }
                    _ => Some(AttentionEvent::Notify),
                }
            } else if rest.is_empty() {
                None
            } else {
                Some(AttentionEvent::Notify)
            }
        }
        b"99" => {
            // OSC 99 is the kitty notification protocol: `99;<metadata>;<body>`.
            // Attention only for a final, displayable notification; see
            // [`kitty_notify_is_attention`].
            let rest = rest?;
            let (metadata, _body) = split_once(rest, b';');
            kitty_notify_is_attention(metadata).then_some(AttentionEvent::Notify)
        }
        b"777" => match rest {
            Some(r) if r.starts_with(b"notify") => Some(AttentionEvent::Notify),
            _ => None,
        },
        _ => None,
    }
}

/// Whether an OSC 99 metadata field (the colon-separated `key=value` part between
/// the `99;` and the body) denotes a final, displayable notification: `d` absent or
/// `d=1`, and `p` absent or `title`/`body`.
fn kitty_notify_is_attention(metadata: &[u8]) -> bool {
    let mut d_final = true;
    let mut p_ok = true;
    for token in metadata.split(|&b| b == b':') {
        let (key, value) = split_once(token, b'=');
        match key {
            b"d" => d_final = value != Some(b"0"),
            b"p" => p_ok = matches!(value, None | Some(b"title" | b"body")),
            _ => {}
        }
    }
    d_final && p_ok
}

/// Whether an OSC 99 metadata field is a `p=?` query (which must never be captured
/// or forwarded, since a reply would be typed back into dux).
fn kitty_notify_is_query(metadata: &[u8]) -> bool {
    metadata.split(|&b| b == b':').any(|token| {
        let (key, value) = split_once(token, b'=');
        key == b"p" && value == Some(b"?")
    })
}

/// Classify an OSC payload for host passthrough capture. Broader than
/// [`classify_osc`]: it also captures progress reports, clipboard SETs, and every
/// non-query OSC 99 part (continuations and `p=close` included). Returns the
/// canonical `ESC ] <payload> ESC \` bytes to forward.
fn capture_osc(payload: &[u8]) -> Option<CapturedSeq> {
    // Refuse a payload with a C0 control byte (< 0x20): the canonical bytes are
    // replayed verbatim to the host terminal, so an embedded CR/LF/ESC could break
    // out of the sequence. Only the forward is refused; in-app classification
    // still fires.
    if payload.iter().any(|&b| b < 0x20) {
        return None;
    }
    let (cmd, rest) = split_once(payload, b';');
    let kind = match cmd {
        b"9" => {
            let rest = rest?;
            let (first, prog_rest) = split_once(rest, b';');
            if first == b"4" {
                match prog_rest.map(|r| split_once(r, b';').0) {
                    Some(state) if is_progress_state(state) => CapturedKind::Progress,
                    // A `9;4` that is not a well-formed progress report is a
                    // notification whose text merely begins `4;`.
                    _ => CapturedKind::Notify,
                }
            } else if rest.is_empty() {
                return None;
            } else {
                CapturedKind::Notify
            }
        }
        b"99" => {
            // Capture every OSC 99 part except a `p=?` query, so a multi-part
            // notification (continuations, then close) reaches the host intact.
            let rest = rest?;
            let (metadata, _body) = split_once(rest, b';');
            if kitty_notify_is_query(metadata) {
                return None;
            }
            CapturedKind::KittyNotify
        }
        b"777" => match rest {
            Some(r) if r.starts_with(b"notify") => CapturedKind::Notify,
            _ => return None,
        },
        b"52" => {
            // `52;<selection>;<data>`. Forward SET only; never a `?` read, whose
            // reply would land in dux's own stdin and be typed at the prompt.
            let rest = rest?;
            let (_selection, data) = split_once(rest, b';');
            match data {
                Some(d) if d != b"?" => CapturedKind::ClipboardSet,
                _ => return None,
            }
        }
        _ => return None,
    };
    Some(CapturedSeq {
        kind,
        bytes: canonical_osc(payload),
    })
}

/// Rebuild an OSC payload into its canonical `ESC ] <payload> ESC \` form,
/// whatever terminator the agent used, so forwarded sequences are uniform.
fn canonical_osc(payload: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(payload.len() + 4);
    out.push(ESC);
    out.push(b']');
    out.extend_from_slice(payload);
    out.push(ESC);
    out.push(b'\\');
    out
}

/// Wrap raw escape-sequence bytes in a tmux passthrough envelope, the inverse of
/// [`tmux_unwrap`], so captured sequences pass through the tmux dux itself runs
/// under.
pub(crate) fn tmux_wrap(bytes: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(bytes.len() + 9);
    out.extend_from_slice(b"\x1bPtmux;");
    for &b in bytes {
        if b == ESC {
            out.push(ESC);
            out.push(ESC);
        } else {
            out.push(b);
        }
    }
    out.push(ESC);
    out.push(b'\\');
    out
}

/// Whether `s` is a well-formed OSC 9;4 progress state: a 1-2 character ASCII-digit
/// token, so a notification whose free text begins `4;` is not swallowed as progress.
fn is_progress_state(s: &[u8]) -> bool {
    (1..=2).contains(&s.len()) && s.iter().all(u8::is_ascii_digit)
}

/// Split `s` at the first occurrence of `sep`. Returns the head and, if `sep`
/// was present, the tail after it (`None` when `sep` is absent).
fn split_once(s: &[u8], sep: u8) -> (&[u8], Option<&[u8]>) {
    match s.iter().position(|&b| b == sep) {
        Some(i) => (&s[..i], Some(&s[i + 1..])),
        None => (s, None),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Feed `chunks` to a scanner reading the reports of a launch of `cli` and answer
    /// every report found.
    fn reports_of(cli: KnownCli, chunks: &[&[u8]]) -> Vec<Vec<u8>> {
        let mut scanner = AttentionScanner::reading_reports(cli);
        let mut found = Vec::new();
        for chunk in chunks {
            scanner.scan(chunk);
            found.extend(scanner.take_reports());
        }
        found
    }

    #[test]
    fn two_reports_in_one_read_split_at_every_byte_come_out_in_order() {
        let stream = b"text\x1b]7577;clear=1\x1b\\more\x1b]7577;argv=x\x07tail";
        let expected = vec![b"clear=1".to_vec(), b"argv=x".to_vec()];
        assert_eq!(
            reports_of(crate::known_cli::copilot::CLI, &[stream]),
            expected
        );
        for cut in 0..=stream.len() {
            let (head, tail) = stream.split_at(cut);
            assert_eq!(
                reports_of(crate::known_cli::copilot::CLI, &[head, tail]),
                expected,
                "split at {cut}"
            );
        }
    }

    #[test]
    fn a_report_inside_a_tmux_envelope_is_read() {
        let stream = b"\x1bPtmux;\x1b\x1b]7577;argv=x\x1b\x1b\\\x1b\\";
        assert_eq!(
            reports_of(crate::known_cli::copilot::CLI, &[stream]),
            vec![b"argv=x".to_vec()]
        );
        for cut in 0..=stream.len() {
            let (head, tail) = stream.split_at(cut);
            assert_eq!(
                reports_of(crate::known_cli::copilot::CLI, &[head, tail]),
                vec![b"argv=x".to_vec()]
            );
        }
    }

    #[test]
    fn a_ten_kib_report_split_in_two_is_read() {
        let mut stream = b"\x1b]7577;".to_vec();
        stream.extend(std::iter::repeat_n(b'a', 10 * 1024));
        stream.extend_from_slice(b"\x1b\\");
        let (head, tail) = stream.split_at(stream.len() / 2);
        let found = reports_of(crate::known_cli::copilot::CLI, &[head, tail]);
        assert_eq!(found.len(), 1);
        assert_eq!(found[0].len(), 10 * 1024);
    }

    #[test]
    fn a_signed_title_line_split_at_every_byte_is_read_as_it_passes() {
        let stream =
            b"a\x1b]1;DUX1 claude 7 10 abc 1 0123\x07b\x1b]0;DUX1 codex 8 11 - 0 4567\x1b\\c";
        let expected = vec![
            b"DUX1 claude 7 10 abc 1 0123".to_vec(),
            b"DUX1 codex 8 11 - 0 4567".to_vec(),
        ];
        for cut in 0..=stream.len() {
            let (head, tail) = stream.split_at(cut);
            assert_eq!(
                reports_of(crate::known_cli::claude::CLI, &[head, tail]),
                expected,
                "split at {cut}"
            );
        }
        let wrapped = b"\x1bPtmux;\x1b\x1b]2;DUX1 grok 7 10 abc 1 0123\x07\x1b\\";
        assert_eq!(
            reports_of(crate::known_cli::claude::CLI, &[wrapped]),
            vec![b"DUX1 grok 7 10 abc 1 0123".to_vec()]
        );
    }

    #[test]
    fn a_title_that_merely_contains_the_signed_prefix_is_not_a_report() {
        let stream = b"\x1b]0;build DUX1 claude 7 10 abc 1 0123\x07\x1b]3;DUX1 claude 7 10 abc 1 0123\x07\x1b]2;DUX1\x07";
        assert_eq!(
            reports_of(crate::known_cli::claude::CLI, &[stream]),
            Vec::<Vec<u8>>::new()
        );
    }

    #[test]
    fn a_codex_title_with_an_id_is_read_and_other_titles_are_not() {
        let named = b"01a27d29-197b-7ae1-a1cf-7b80a... | Reply ok";
        let mut stream = b"\x1b]0;".to_vec();
        stream.extend_from_slice(named);
        stream.extend_from_slice(b"\x07\x1b]0;\x07\x1b]0;~/work: vim\x07\x1b]1;");
        stream.extend_from_slice(named);
        stream.push(0x07);
        assert_eq!(
            reports_of(crate::known_cli::codex::CLI, &[&stream]),
            vec![named.to_vec()]
        );
    }

    #[test]
    fn a_launch_takes_only_its_own_clis_reports_and_every_signed_line() {
        let stream = b"\x1b]0;01a27d29-197b-7ae1-a1cf-7b80a... | Reply ok\x07\x1b]7577;argv=x\x07\x1b]2;DUX1 claude 7 10 abc 1 0123\x07";
        let signed = b"DUX1 claude 7 10 abc 1 0123".to_vec();
        assert_eq!(
            reports_of(crate::known_cli::claude::CLI, &[stream]),
            vec![signed.clone()]
        );
        assert_eq!(
            reports_of(crate::known_cli::copilot::CLI, &[stream]),
            vec![b"argv=x".to_vec(), signed]
        );
        let mut long = b"\x1b]7577;".to_vec();
        long.extend(std::iter::repeat_n(b'a', 10 * 1024));
        long.extend_from_slice(b"\x1b\\");
        let (head, tail) = long.split_at(long.len() / 2);
        assert_eq!(
            reports_of(crate::known_cli::codex::CLI, &[head, tail]),
            Vec::<Vec<u8>>::new()
        );
    }

    #[test]
    fn a_scanner_not_reading_reports_finds_none() {
        let mut scanner = AttentionScanner::new();
        scanner.scan(b"\x1b]7577;argv=x\x07");
        assert_eq!(scanner.take_reports(), Vec::<Vec<u8>>::new());
    }

    use crate::program_status::{StatusSignal, Terminator};

    /// Feed `chunks` to a status-reading scanner; a question's end is made an
    /// offset in the whole stream.
    fn status_from(chunks: &[&[u8]]) -> Vec<StatusSignal> {
        let mut scanner = AttentionScanner::new().reading_status();
        let mut found = Vec::new();
        let mut start = 0;
        for chunk in chunks {
            scanner.scan(chunk);
            for mut signal in scanner.take_status() {
                if let StatusSignal::SupportQuestion { ends_at, .. } = &mut signal {
                    *ends_at += start;
                }
                found.push(signal);
            }
            start += chunk.len();
        }
        found
    }

    fn status_report(payload: &[u8]) -> StatusSignal {
        crate::program_status::signal_in_osc(payload, Terminator::Bel, 0).expect("a report")
    }

    #[test]
    fn status_signals_split_at_every_byte_come_out_whole_and_in_order() {
        // Copilot's report in a tmux envelope, OpenCode's and Codex's plain, as recorded.
        let mut stream =
            b"a\x1bPtmux;\x1b\x1b]7501;state=idle:app=copilot\x1b\x1b\\\x1b\\".to_vec();
        stream.extend_from_slice(b"\x1b]7501;state=clear:id=ses_trial0000000000000000000001\x1b\\");
        stream.extend_from_slice(b"c\x1bc\x1b]133;A;cl=m\x07");
        stream.extend_from_slice(
            b"\x1b]7501;state=blocked:app=codex:kind=permission:id=startup/trust\x07",
        );
        stream.extend_from_slice(b"\x1b]7501;?\x1b\\");
        let question_end = stream.len();
        stream.extend_from_slice(b"\x1b[c\x1b]7501;?\x07");
        let expected = vec![
            status_report(b"7501;state=idle:app=copilot"),
            status_report(b"7501;state=clear:id=ses_trial0000000000000000000001"),
            StatusSignal::FullReset,
            StatusSignal::PromptStart,
            status_report(b"7501;state=blocked:app=codex:kind=permission:id=startup/trust"),
            StatusSignal::SupportQuestion {
                ends_at: question_end,
                terminator: Terminator::St,
            },
            StatusSignal::SupportQuestion {
                ends_at: stream.len(),
                terminator: Terminator::Bel,
            },
        ];
        assert_eq!(status_from(&[&stream]), expected);
        for cut in 0..=stream.len() {
            let (head, tail) = stream.split_at(cut);
            assert_eq!(status_from(&[head, tail]), expected, "split at {cut}");
        }
        let bytes: Vec<&[u8]> = stream.chunks(1).collect();
        assert_eq!(status_from(&bytes), expected);
    }

    /// The emulator answers a query and resets inside a tmux envelope as it does
    /// outside one, so a wrapped question ends where its wrapped bytes end. When
    /// a later read completes the envelope, the emulator saw the question in the
    /// read before, so its answer goes first in the read that completes it.
    #[test]
    fn a_wrapped_question_and_reset_count_as_plain_ones() {
        let stream: &[u8] = b"\x1bPtmux;\x1b\x1b]7501;?\x1b\x1b\\\x1b\x1bc\x1b\x1b]133;A\x07\x1b\\";
        let question_end = b"\x1bPtmux;\x1b\x1b]7501;?\x1b\x1b\\".len();
        for cut in 0..=stream.len() {
            let ends_at = if (question_end..stream.len()).contains(&cut) {
                cut
            } else {
                question_end
            };
            let expected = vec![
                StatusSignal::SupportQuestion {
                    ends_at,
                    terminator: Terminator::St,
                },
                StatusSignal::FullReset,
                StatusSignal::PromptStart,
            ];
            let (head, tail) = stream.split_at(cut);
            assert_eq!(status_from(&[head, tail]), expected, "split at {cut}");
        }
    }

    #[test]
    fn the_longest_report_split_in_two_is_read_plain_and_wrapped() {
        let mut payload = b"7501;state=idle:pad=".to_vec();
        payload.resize(crate::program_status::MAX_SEQUENCE_LEN - 4, b'x');
        let plain = [&b"\x1b]"[..], &payload, b"\x1b\\"].concat();
        let wrapped = [&b"\x1bPtmux;\x1b\x1b]"[..], &payload, b"\x1b\x1b\\\x1b\\"].concat();
        for stream in [plain, wrapped] {
            let (head, tail) = stream.split_at(stream.len() - 1);
            assert_eq!(
                status_from(&[head, tail]),
                vec![status_report(&payload)],
                "{} bytes",
                stream.len()
            );
        }
    }

    #[test]
    fn a_scanner_not_reading_status_finds_none() {
        let mut scanner = AttentionScanner::new();
        scanner.scan(b"\x1b]7501;state=idle\x07\x1bc\x1b]7501;?\x07");
        assert_eq!(scanner.take_status(), Vec::new());
    }

    fn scan_once(bytes: &[u8]) -> Vec<AttentionEvent> {
        AttentionScanner::new().scan(bytes)
    }

    #[test]
    fn osc9_notify_bel_terminated() {
        assert_eq!(
            scan_once(b"\x1b]9;Claude needs your permission\x07"),
            vec![AttentionEvent::Notify]
        );
    }

    #[test]
    fn osc9_notify_st_terminated() {
        assert_eq!(
            scan_once(b"\x1b]9;done\x1b\\"),
            vec![AttentionEvent::Notify]
        );
    }

    #[test]
    fn osc777_notify() {
        assert_eq!(
            scan_once(b"\x1b]777;notify;Title;Body\x07"),
            vec![AttentionEvent::Notify]
        );
    }

    #[test]
    fn osc777_non_notify_ignored() {
        assert_eq!(scan_once(b"\x1b]777;something;else\x07"), vec![]);
    }

    #[test]
    fn osc9_empty_message_ignored() {
        // The BEL here terminates the OSC, so it is NOT a bare ding.
        assert_eq!(scan_once(b"\x1b]9;\x07"), vec![]);
    }

    #[test]
    fn osc94_progress_working_state1() {
        assert_eq!(
            scan_once(b"\x1b]9;4;1;50\x07"),
            vec![AttentionEvent::Progress { working: true }]
        );
    }

    #[test]
    fn osc94_progress_indeterminate_state3() {
        assert_eq!(
            scan_once(b"\x1b]9;4;3;0\x07"),
            vec![AttentionEvent::Progress { working: true }]
        );
    }

    #[test]
    fn osc94_progress_idle_state0() {
        assert_eq!(
            scan_once(b"\x1b]9;4;0;0\x07"),
            vec![AttentionEvent::Progress { working: false }]
        );
    }

    #[test]
    fn osc94_progress_error_state2_is_idle() {
        assert_eq!(
            scan_once(b"\x1b]9;4;2;0\x07"),
            vec![AttentionEvent::Progress { working: false }]
        );
    }

    #[test]
    fn osc94_two_digit_state_is_progress() {
        // A 2-digit numeric state is still a well-formed progress report (and any
        // state other than 1/3 reads as idle).
        assert_eq!(
            scan_once(b"\x1b]9;4;10;50\x07"),
            vec![AttentionEvent::Progress { working: false }]
        );
    }

    #[test]
    fn osc9_notify_body_starting_four_is_not_progress() {
        assert_eq!(
            scan_once(b"\x1b]9;4;hello there\x07"),
            vec![AttentionEvent::Notify]
        );
    }

    #[test]
    fn osc9_notify_body_four_space_text_is_notify() {
        // "9;4 tests failing" has no second ';', so "first" is "4 tests failing"
        // (not "4") and it is a plain notification.
        assert_eq!(
            scan_once(b"\x1b]9;4 tests failing\x07"),
            vec![AttentionEvent::Notify]
        );
    }

    #[test]
    fn osc9_bare_four_no_state_is_notify() {
        assert_eq!(scan_once(b"\x1b]9;4\x07"), vec![AttentionEvent::Notify]);
    }

    #[test]
    fn osc94_never_emits_notify() {
        let events = scan_once(b"\x1b]9;4;1;10\x07");
        assert!(!events.contains(&AttentionEvent::Notify));
    }

    #[test]
    fn plain_text_around_notify() {
        assert_eq!(
            scan_once(b"hello world\x1b]9;ping\x07more text"),
            vec![AttentionEvent::Notify]
        );
    }

    #[test]
    fn multiple_events_one_chunk() {
        assert_eq!(
            scan_once(b"\x1b]9;4;1;0\x07\x1b]9;ping\x07\x1b]9;4;0;0\x07"),
            vec![
                AttentionEvent::Progress { working: true },
                AttentionEvent::Notify,
                AttentionEvent::Progress { working: false },
            ]
        );
    }

    #[test]
    fn bare_bell_emits_bell() {
        assert_eq!(scan_once(b"\x07"), vec![AttentionEvent::Bell]);
        assert_eq!(scan_once(b"ding\x07here"), vec![AttentionEvent::Bell]);
    }

    #[test]
    fn bell_terminating_osc_does_not_emit_bell() {
        assert_eq!(scan_once(b"\x1b]9;hi\x07"), vec![AttentionEvent::Notify]);
    }

    #[test]
    fn bell_inside_dcs_payload_does_not_emit_bell() {
        // A 0x07 inside a (non-tmux) DCS envelope is structural, not a ding.
        assert_eq!(scan_once(b"\x1bP1;2q\x07\x1b\\"), vec![]);
    }

    #[test]
    fn bell_detected_across_chunk_split() {
        let mut scanner = AttentionScanner::new();
        assert_eq!(scanner.scan(b"a"), vec![]);
        assert_eq!(scanner.scan(b"\x07"), vec![AttentionEvent::Bell]);
    }

    #[test]
    fn split_across_two_chunks() {
        let mut scanner = AttentionScanner::new();
        assert_eq!(scanner.scan(b"\x1b]9;Cla"), vec![]);
        assert_eq!(
            scanner.scan(b"ude needs you\x07"),
            vec![AttentionEvent::Notify]
        );
    }

    #[test]
    fn split_right_after_esc() {
        let mut scanner = AttentionScanner::new();
        assert_eq!(scanner.scan(b"text\x1b"), vec![]);
        assert_eq!(scanner.scan(b"]9;hi\x07"), vec![AttentionEvent::Notify]);
    }

    #[test]
    fn split_st_terminator_across_chunks() {
        let mut scanner = AttentionScanner::new();
        // The ESC of the ST lands at the end of the first chunk.
        assert_eq!(scanner.scan(b"\x1b]9;msg\x1b"), vec![]);
        assert_eq!(scanner.scan(b"\\rest"), vec![AttentionEvent::Notify]);
    }

    #[test]
    fn tmux_wrapped_notify() {
        // ESC P tmux; <ESC doubled> ] 9 ; msg BEL ESC \
        let bytes = b"\x1bPtmux;\x1b\x1b]9;wrapped\x07\x1b\\";
        assert_eq!(scan_once(bytes), vec![AttentionEvent::Notify]);
    }

    #[test]
    fn tmux_wrapped_notify_ending_in_st() {
        // The inner OSC ends in `ESC \`, doubled to `ESC ESC \` by tmux,
        // before the envelope's own `ESC \`.
        let bytes = b"\x1bPtmux;\x1b\x1b]9;wrapped\x1b\x1b\\\x1b\\";
        assert_eq!(scan_once(bytes), vec![AttentionEvent::Notify]);
    }

    #[test]
    fn a_plain_dcs_ends_at_its_first_st() {
        // Outside a tmux envelope a doubled ESC is not an escaped byte, so the
        // second ESC with the backslash ends the DCS and what follows is read.
        let bytes = b"\x1bPq\x1b\x1b\\\x1b]9;after\x07";
        assert_eq!(scan_once(bytes), vec![AttentionEvent::Notify]);
    }

    #[test]
    fn tmux_wrapped_progress() {
        let bytes = b"\x1bPtmux;\x1b\x1b]9;4;1;20\x07\x1b\\";
        assert_eq!(
            scan_once(bytes),
            vec![AttentionEvent::Progress { working: true }]
        );
    }

    #[test]
    fn garbage_flood_bounds_carry() {
        let mut scanner = AttentionScanner::new();
        let mut junk = vec![ESC, b']'];
        junk.extend(std::iter::repeat_n(b'x', 100_000));
        assert_eq!(scanner.scan(&junk), vec![]);
        assert!(scanner.carry.len() <= MAX_CARRY);
        assert_eq!(scanner.overflow_drops(), 1);
        assert_eq!(
            scanner.scan(b"\x1b]9;after\x07"),
            vec![AttentionEvent::Notify]
        );
    }

    #[test]
    fn incomplete_sequence_never_double_emits() {
        let mut scanner = AttentionScanner::new();
        let bytes = b"\x1b]9;hi\x07";
        let mut total = Vec::new();
        for b in bytes {
            total.extend(scanner.scan(&[*b]));
        }
        assert_eq!(total, vec![AttentionEvent::Notify]);
    }

    #[test]
    fn slow_drip_long_osc_fires_once() {
        // A long OSC dripped one byte at a time: the resume offset means the
        // terminator search never rescans the carried prefix, and the event still
        // fires exactly once, at the end. Kept under MAX_CARRY so it is never
        // dropped.
        let mut scanner = AttentionScanner::new();
        let mut bytes = b"\x1b]9;".to_vec();
        bytes.extend(std::iter::repeat_n(b'a', 3990));
        bytes.push(BEL);
        assert!(bytes.len() <= MAX_CARRY);
        let mut total = Vec::new();
        for b in &bytes {
            total.extend(scanner.scan(&[*b]));
        }
        assert_eq!(total, vec![AttentionEvent::Notify]);
        assert_eq!(scanner.overflow_drops(), 0);
    }

    #[test]
    fn unrelated_osc_ignored() {
        // OSC 0 (window title) and OSC 11 (color query) must not flag attention.
        assert_eq!(scan_once(b"\x1b]0;my title\x07"), vec![]);
        assert_eq!(scan_once(b"\x1b]11;?\x07"), vec![]);
    }

    #[test]
    fn osc99_bare_body_is_notify() {
        assert_eq!(
            scan_once(b"\x1b]99;;Build finished\x07"),
            vec![AttentionEvent::Notify]
        );
    }

    #[test]
    fn osc99_title_and_body_are_notify() {
        assert_eq!(
            scan_once(b"\x1b]99;p=title;Hi\x1b\\"),
            vec![AttentionEvent::Notify]
        );
        assert_eq!(
            scan_once(b"\x1b]99;d=1:p=body;Details\x07"),
            vec![AttentionEvent::Notify]
        );
    }

    #[test]
    fn osc99_continuation_and_control_are_not_notify() {
        // d=0 is a continuation, not the final notification.
        assert_eq!(scan_once(b"\x1b]99;d=0;partial\x07"), vec![]);
        // p=close tears down a notification; p=? is a query. Neither is attention.
        assert_eq!(scan_once(b"\x1b]99;p=close;\x07"), vec![]);
        assert_eq!(scan_once(b"\x1b]99;p=?;\x07"), vec![]);
    }

    #[test]
    fn osc99_inside_tmux_envelope_is_notify() {
        let bytes = b"\x1bPtmux;\x1b\x1b]99;;wrapped\x07\x1b\\";
        assert_eq!(scan_once(bytes), vec![AttentionEvent::Notify]);
    }

    fn capture_once(bytes: &[u8]) -> Vec<CapturedSeq> {
        let mut cap = Vec::new();
        AttentionScanner::new().scan_full(bytes, Some(&mut cap));
        cap
    }

    #[test]
    fn capture_notify_progress_and_clipboard() {
        let caps =
            capture_once(b"\x1b]9;done\x07\x1b]9;4;1;50\x07\x1b]52;c;aGVsbG8=\x07\x1b]99;;hi\x07");
        let kinds: Vec<CapturedKind> = caps.iter().map(|c| c.kind).collect();
        assert_eq!(
            kinds,
            vec![
                CapturedKind::Notify,
                CapturedKind::Progress,
                CapturedKind::ClipboardSet,
                CapturedKind::KittyNotify,
            ]
        );
        // Canonical ST-terminated form regardless of the original terminator.
        assert_eq!(caps[0].bytes, b"\x1b]9;done\x1b\\");
    }

    #[test]
    fn capture_canonicalizes_bel_to_st() {
        let caps = capture_once(b"\x1b]9;ping\x07");
        assert_eq!(caps.len(), 1);
        assert_eq!(caps[0].bytes, b"\x1b]9;ping\x1b\\".to_vec());
    }

    #[test]
    fn capture_rejects_c0_control_bytes_in_payload() {
        // An OSC 9 whose body carries an embedded CR/LF must not be captured for
        // host forwarding (a control byte could break out of the sequence).
        assert_eq!(
            capture_once(b"\x1b]9;line1\rline2\x07"),
            Vec::<CapturedSeq>::new()
        );
        assert_eq!(
            capture_once(b"\x1b]9;line1\nline2\x07"),
            Vec::<CapturedSeq>::new()
        );
        // Attention classification is independent of capture: the same bytes still
        // register as a Notify for dux's own in-app chrome.
        assert_eq!(
            scan_once(b"\x1b]9;line1\rline2\x07"),
            vec![AttentionEvent::Notify]
        );
    }

    #[test]
    fn capture_never_records_clipboard_read() {
        assert_eq!(capture_once(b"\x1b]52;c;?\x07"), Vec::<CapturedSeq>::new());
    }

    #[test]
    fn capture_never_records_kitty_query() {
        assert_eq!(capture_once(b"\x1b]99;p=?;\x07"), Vec::<CapturedSeq>::new());
    }

    #[test]
    fn capture_records_kitty_continuation_and_close() {
        // Continuations and close are captured for protocol integrity even though
        // they are not attention events.
        let caps = capture_once(b"\x1b]99;d=0;part\x07\x1b]99;p=close;\x07");
        assert_eq!(caps.len(), 2);
        assert!(caps.iter().all(|c| c.kind == CapturedKind::KittyNotify));
    }

    #[test]
    fn capture_ignores_unrelated_osc() {
        // Title, color query, and hyperlinks are not passthrough-captured.
        assert_eq!(capture_once(b"\x1b]0;title\x07"), Vec::<CapturedSeq>::new());
        assert_eq!(
            capture_once(b"\x1b]8;;https://x\x07"),
            Vec::<CapturedSeq>::new()
        );
    }

    #[test]
    fn capture_from_inside_tmux_envelope_is_unwrapped() {
        let caps = capture_once(b"\x1bPtmux;\x1b\x1b]9;msg\x07\x1b\\");
        assert_eq!(caps.len(), 1);
        assert_eq!(caps[0].bytes, b"\x1b]9;msg\x1b\\".to_vec());
    }

    #[test]
    fn tmux_wrap_is_inverse_of_unwrap() {
        let payload = b"\x1b]9;hello\x1b\\".to_vec();
        let wrapped = tmux_wrap(&payload);
        // Strip the ESC P and trailing ESC \ to get the DCS inner content.
        let inner = &wrapped[2..wrapped.len() - 2];
        assert_eq!(tmux_unwrap(inner), Some(payload));
    }
}
