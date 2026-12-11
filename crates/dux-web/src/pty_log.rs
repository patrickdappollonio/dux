//! The log lines a PTY socket writes, as pure formatters, so their exact text is
//! under test: when a user reports "my terminal is blank", only a line naming the
//! connection and the pty explains which claim won or which send timed out.

use dux_core::pty_owners::ResizeIntent;

/// Why a resize frame was refused; a small enum so a third refusal cannot be
/// added without teaching the formatter, whose match is exhaustive.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ResizeRefusal {
    /// Somebody else owns the pty and the frame did not ask to take over.
    /// Ordinary, expected traffic: a watcher's window really does change size.
    NonOwnerPlainResize,
    /// The frame asked to take over but named a predecessor that neither holds the
    /// row nor was the last to hold it, the ghost-succession frame the CAS refuses.
    ExpectedOwnerMismatch,
}

/// Which send failed or ran past its deadline, for the reap line.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FailedSend {
    /// The periodic WebSocket Ping that reaps a dead or half-open peer.
    LivenessPing,
    /// The `connected` handshake. A client that never receives it never learns
    /// its own connection id or who owns the pty.
    ConnectedHandshake,
    /// The scrollback replay. A client that never receives it sits in front of
    /// a permanently blank terminal.
    ScrollbackReplay,
}

impl FailedSend {
    fn label(self) -> &'static str {
        match self {
            FailedSend::LivenessPing => "liveness ping",
            FailedSend::ConnectedHandshake => "connected handshake",
            FailedSend::ScrollbackReplay => "scrollback replay",
        }
    }
}

/// How a device is named in a log line when it presented no `User-Agent`.
fn device_label(device: Option<&str>) -> &str {
    device.unwrap_or("no device label")
}

/// A pty changed hands: `conn_id` now owns input and sizing. The line names how the
/// claim won, because a press and a self-succession share the same wire flag.
pub fn describe_claim_granted(
    pty_id: &str,
    conn_id: u64,
    device: Option<&str>,
    intent: ResizeIntent,
) -> String {
    let how = match intent {
        ResizeIntent::TakeOver {
            expected_owner: Some(ghost),
        } => {
            format!(
                "a self-succession of its own earlier connection {ghost}, taking the row \
                 from it or claiming the row after it let go"
            )
        }
        ResizeIntent::TakeOver {
            expected_owner: None,
        } => "an explicit take-over".to_string(),
        ResizeIntent::Plain => "a plain claim of a pty nobody was driving".to_string(),
    };
    format!(
        "PTY {pty_id}: input and sizing ownership granted to connection {conn_id} \
         ({device}) by {how}",
        device = device_label(device)
    )
}

/// A resize frame was refused, naming who does own the pty and why the frame
/// lost.
pub fn describe_claim_refused(
    pty_id: &str,
    conn_id: u64,
    current_owner: Option<u64>,
    reason: ResizeRefusal,
) -> String {
    let owner = match current_owner {
        Some(id) => format!("connection {id} currently owns it"),
        None => "nobody currently owns it".to_string(),
    };
    let why = match reason {
        ResizeRefusal::NonOwnerPlainResize => {
            "the frame did not ask to take over, and attaching never steals"
        }
        ResizeRefusal::ExpectedOwnerMismatch => {
            "the take-over named a predecessor that neither holds the row nor was the \
             last to hold it, so it was superseded before it arrived"
        }
    };
    format!(
        "PTY {pty_id}: resize from connection {conn_id} refused whole, nothing applied \
         and nothing broadcast; {owner} and {why}"
    )
}

/// A resize frame named a grid outside the bounds a PTY supports.
pub fn describe_resize_out_of_bounds(pty_id: &str, conn_id: u64, rows: u16, cols: u16) -> String {
    format!(
        "PTY {pty_id}: resize from connection {conn_id} to {cols}x{rows} refused whole, \
         nothing applied, claimed or broadcast; a terminal grid must be between {}x{} and \
         {}x{} (columns by rows)",
        dux_core::pty::PTY_MIN_COLS,
        dux_core::pty::PTY_MIN_ROWS,
        dux_core::pty::PTY_MAX_COLS,
        dux_core::pty::PTY_MAX_ROWS,
    )
}

/// A socket ended and gave the pty back.
pub fn describe_ownership_released(pty_id: &str, conn_id: u64, epoch: u64) -> String {
    format!(
        "PTY {pty_id}: connection {conn_id} released input and sizing ownership at \
         epoch {epoch} as its socket closed"
    )
}

/// A connection is being torn down because a send failed or ran past its
/// deadline.
pub fn describe_connection_reaped(conn_id: u64, failed: FailedSend) -> String {
    format!(
        "PTY connection {conn_id} reaped: its {failed} send failed or ran past the \
         send deadline, so the socket is torn down and its pty ownership released",
        failed = failed.label()
    )
}

/// A connection is being closed because its peer sent nothing past the quiet
/// deadline, so no send failed.
pub fn describe_quiet_peer(conn_id: u64) -> String {
    format!(
        "PTY connection {conn_id} reaped: its peer sent nothing, not even a pong, past the \
         quiet deadline, so the socket is torn down and its pty ownership released"
    )
}

/// The scrollback replay reached the client (debug: one line per socket open).
pub fn describe_replay_sent(pty_id: &str, generation: u64, bytes: usize) -> String {
    format!("PTY {pty_id}: replay generation {generation} sent, {bytes} bytes")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_out_of_bounds_resize_line_reads_as_one_sentence() {
        let line = describe_resize_out_of_bounds("s1", 7, 0, 0);
        assert!(
            line.contains("to 0x0 refused whole, nothing applied"),
            "{line}"
        );
        assert!(!line.contains("  "), "{line}");
    }

    #[test]
    fn a_granted_claim_names_the_pty_the_connection_the_device_and_how_it_won() {
        assert_eq!(
            describe_claim_granted(
                "s1",
                7,
                Some("Chrome UA"),
                ResizeIntent::TakeOver {
                    expected_owner: None
                }
            ),
            "PTY s1: input and sizing ownership granted to connection 7 (Chrome UA) \
             by an explicit take-over"
        );
        assert_eq!(
            describe_claim_granted("term-2", 0, None, ResizeIntent::Plain),
            "PTY term-2: input and sizing ownership granted to connection 0 \
             (no device label) by a plain claim of a pty nobody was driving"
        );
    }

    /// A self-succession is not a press, and the line has to say which. Both are
    /// flagged take-overs on the wire, but one is a person deciding to take a
    /// terminal from another device and the other is a blipped owner meeting its
    /// own dead connection, which happens on every mobile drop. Reading a log
    /// full of "an explicit take-over" and looking for the user who pressed the
    /// button is a wasted support round trip.
    #[test]
    fn a_granted_claim_tells_a_self_succession_from_a_press() {
        assert_eq!(
            describe_claim_granted(
                "s1",
                7,
                Some("Chrome UA"),
                ResizeIntent::TakeOver {
                    expected_owner: Some(4)
                }
            ),
            "PTY s1: input and sizing ownership granted to connection 7 (Chrome UA) \
             by a self-succession of its own earlier connection 4, taking the row from \
             it or claiming the row after it let go"
        );
    }

    #[test]
    fn a_refused_resize_names_the_current_owner_and_the_reason() {
        assert_eq!(
            describe_claim_refused("s1", 9, Some(4), ResizeRefusal::NonOwnerPlainResize),
            "PTY s1: resize from connection 9 refused whole, nothing applied and \
             nothing broadcast; connection 4 currently owns it and the frame did not \
             ask to take over, and attaching never steals"
        );
        assert_eq!(
            describe_claim_refused("s1", 9, Some(4), ResizeRefusal::ExpectedOwnerMismatch),
            "PTY s1: resize from connection 9 refused whole, nothing applied and \
             nothing broadcast; connection 4 currently owns it and the take-over named \
             a predecessor that neither holds the row nor was the last to hold it, so it \
             was superseded before it arrived"
        );
        assert_eq!(
            describe_claim_refused("s1", 9, None, ResizeRefusal::ExpectedOwnerMismatch),
            "PTY s1: resize from connection 9 refused whole, nothing applied and \
             nothing broadcast; nobody currently owns it and the take-over named a \
             predecessor that neither holds the row nor was the last to hold it, so it \
             was superseded before it arrived"
        );
    }

    #[test]
    fn a_release_names_the_pty_the_connection_and_the_epoch() {
        assert_eq!(
            describe_ownership_released("term-1", 3, 12),
            "PTY term-1: connection 3 released input and sizing ownership at epoch 12 \
             as its socket closed"
        );
    }

    #[test]
    fn a_reap_names_the_connection_and_which_send_failed() {
        assert_eq!(
            describe_connection_reaped(5, FailedSend::LivenessPing),
            "PTY connection 5 reaped: its liveness ping send failed or ran past the \
             send deadline, so the socket is torn down and its pty ownership released"
        );
        assert_eq!(
            describe_connection_reaped(5, FailedSend::ConnectedHandshake),
            "PTY connection 5 reaped: its connected handshake send failed or ran past \
             the send deadline, so the socket is torn down and its pty ownership released"
        );
        assert_eq!(
            describe_connection_reaped(5, FailedSend::ScrollbackReplay),
            "PTY connection 5 reaped: its scrollback replay send failed or ran past the \
             send deadline, so the socket is torn down and its pty ownership released"
        );
    }

    #[test]
    fn a_quiet_peer_is_reaped_for_saying_nothing_not_for_a_failed_send() {
        let line = describe_quiet_peer(5);
        assert!(
            line.contains("connection 5"),
            "the line names the connection: {line}"
        );
        assert!(
            !line.contains("send failed") && !line.contains("liveness ping"),
            "nothing was sent, so no send failed: {line}"
        );
        assert!(
            describe_connection_reaped(5, FailedSend::LivenessPing)
                .contains("its liveness ping send failed"),
            "a ping send that really failed keeps its own line"
        );
    }

    #[test]
    fn a_replay_line_names_the_generation_and_the_byte_count() {
        assert_eq!(
            describe_replay_sent("s1", 4, 2048),
            "PTY s1: replay generation 4 sent, 2048 bytes"
        );
    }
}
