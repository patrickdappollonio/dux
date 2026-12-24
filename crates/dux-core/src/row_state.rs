//! The sidebar row state priority ladder, core-owned and shared by rule with the
//! web's `flatList.ts` and `flatTerminals.ts`, both pinned by shared test vectors.

use crate::engine::tab_status::TurnFailure;
use crate::model::SessionStatus;

/// A row's resolved state, in priority order. Terminals produce only `Closing`,
/// `Typing`, `Busy` and `Idle`, since a live PTY cannot be detached or exited.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RowState {
    /// The agent is asking for attention.
    NeedsAttention,
    /// Its last turn failed, and nobody has looked at it since.
    FailedUnseen,
    /// Someone is typing into it.
    Typing,
    /// It is working or running something.
    Busy,
    /// Its last turn failed, and somebody has looked at it since.
    Failed,
    /// It is live and quiet.
    Idle,
    /// The agent is stopped and can be reconnected.
    Detached,
    /// The agent's provider exited on its own.
    Exited,
    /// A person closed it and its program has not exited yet.
    Closing,
}

/// What an agent row's live state is decided from, beside its status.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct AgentRowFacts {
    /// The agent is working.
    pub working: bool,
    /// Someone is typing into it.
    pub typing: bool,
    /// It asked for attention.
    pub needs_attention: bool,
    /// Its last turn failed, and whether somebody has looked at it since.
    pub failed: Option<TurnFailure>,
}

/// What a terminal row's live state is decided from.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct TerminalRowFacts {
    /// Output is streaming or a foreground app runs in it.
    pub working: bool,
    /// Someone is typing into it.
    pub typing: bool,
    /// Every tab of it is closing.
    pub closing: bool,
}

/// The agent-row state ladder: needs-attention wins, then a failure nobody has
/// looked at; then an active agent that is typing outranks working outranks a
/// failure somebody looked at outranks idle; then the non-active statuses.
pub fn agent_row_state(status: SessionStatus, facts: AgentRowFacts) -> RowState {
    let AgentRowFacts {
        working,
        typing,
        needs_attention,
        failed,
    } = facts;
    if needs_attention {
        return RowState::NeedsAttention;
    }
    if failed == Some(TurnFailure::Unseen) {
        return RowState::FailedUnseen;
    }
    match status {
        SessionStatus::Active if typing => RowState::Typing,
        SessionStatus::Active if working => RowState::Busy,
        SessionStatus::Active if failed.is_some() => RowState::Failed,
        SessionStatus::Active => RowState::Idle,
        SessionStatus::Detached => RowState::Detached,
        SessionStatus::Exited => RowState::Exited,
    }
}

/// The terminal-row state ladder: closing outranks typing outranks busy
/// (running) outranks idle. A terminal has no needs-attention/detached/exited states.
pub fn terminal_row_state(facts: TerminalRowFacts) -> RowState {
    let TerminalRowFacts {
        working,
        typing,
        closing,
    } = facts;
    if closing {
        RowState::Closing
    } else if typing {
        RowState::Typing
    } else if working {
        RowState::Busy
    } else {
        RowState::Idle
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    // ── SHARED VECTORS with flatList.test.ts `stateWord` ───────────────────────
    #[test]
    fn agent_row_state_priority_ladder() {
        use SessionStatus::{Active, Detached, Exited};
        // (status, working, typing, needs_attention)
        assert_eq!(
            agent_row_state(
                Active,
                AgentRowFacts {
                    working: true,
                    typing: false,
                    needs_attention: false,
                    ..AgentRowFacts::default()
                }
            ),
            RowState::Busy,
        );
        assert_eq!(
            agent_row_state(
                Active,
                AgentRowFacts {
                    working: false,
                    typing: false,
                    needs_attention: false,
                    ..AgentRowFacts::default()
                }
            ),
            RowState::Idle,
        );
        assert_eq!(
            agent_row_state(
                Detached,
                AgentRowFacts {
                    working: false,
                    typing: false,
                    needs_attention: false,
                    ..AgentRowFacts::default()
                }
            ),
            RowState::Detached,
        );
        assert_eq!(
            agent_row_state(
                Exited,
                AgentRowFacts {
                    working: false,
                    typing: false,
                    needs_attention: false,
                    ..AgentRowFacts::default()
                }
            ),
            RowState::Exited,
        );
        // Typing outranks working for an active agent.
        assert_eq!(
            agent_row_state(
                Active,
                AgentRowFacts {
                    working: true,
                    typing: true,
                    needs_attention: false,
                    ..AgentRowFacts::default()
                }
            ),
            RowState::Typing
        );
        // Needs-attention wins over every other state, including working and a
        // non-active status.
        assert_eq!(
            agent_row_state(
                Active,
                AgentRowFacts {
                    working: true,
                    typing: false,
                    needs_attention: true,
                    ..AgentRowFacts::default()
                }
            ),
            RowState::NeedsAttention,
        );
        assert_eq!(
            agent_row_state(
                Detached,
                AgentRowFacts {
                    working: false,
                    typing: false,
                    needs_attention: true,
                    ..AgentRowFacts::default()
                }
            ),
            RowState::NeedsAttention,
        );
    }

    // ── SHARED VECTORS with flatList.test.ts `stateWord`, the failed rungs ─────
    #[test]
    fn a_failed_turn_sits_on_its_two_rungs() {
        use SessionStatus::{Active, Detached};
        let unseen = AgentRowFacts {
            failed: Some(TurnFailure::Unseen),
            ..AgentRowFacts::default()
        };
        let seen = AgentRowFacts {
            failed: Some(TurnFailure::Seen),
            ..AgentRowFacts::default()
        };
        // Unseen: below needs-attention, above typing and working.
        assert_eq!(agent_row_state(Active, unseen), RowState::FailedUnseen);
        assert_eq!(
            agent_row_state(
                Active,
                AgentRowFacts {
                    needs_attention: true,
                    ..unseen
                }
            ),
            RowState::NeedsAttention
        );
        assert_eq!(
            agent_row_state(
                Active,
                AgentRowFacts {
                    typing: true,
                    working: true,
                    ..unseen
                }
            ),
            RowState::FailedUnseen
        );
        // Seen: below typing and working, above idle, for an active agent only.
        assert_eq!(agent_row_state(Active, seen), RowState::Failed);
        assert_eq!(
            agent_row_state(
                Active,
                AgentRowFacts {
                    working: true,
                    ..seen
                }
            ),
            RowState::Busy
        );
        assert_eq!(
            agent_row_state(
                Active,
                AgentRowFacts {
                    typing: true,
                    ..seen
                }
            ),
            RowState::Typing
        );
        assert_eq!(agent_row_state(Detached, seen), RowState::Detached);
    }

    // ── SHARED VECTORS with flatTerminals.test.ts `terminalStateWord` ──────────
    #[test]
    fn terminal_row_state_priority_ladder() {
        assert_eq!(
            terminal_row_state(TerminalRowFacts {
                working: false,
                typing: false,
                closing: false,
            }),
            RowState::Idle
        );
        assert_eq!(
            terminal_row_state(TerminalRowFacts {
                working: true,
                typing: false,
                closing: false,
            }),
            RowState::Busy
        );
        assert_eq!(
            terminal_row_state(TerminalRowFacts {
                working: false,
                typing: true,
                closing: false,
            }),
            RowState::Typing
        );
        // Typing outranks running.
        assert_eq!(
            terminal_row_state(TerminalRowFacts {
                working: true,
                typing: true,
                closing: false,
            }),
            RowState::Typing
        );
        // A row whose every tab is closing reads Closing, whatever it last did.
        assert_eq!(
            terminal_row_state(TerminalRowFacts {
                working: true,
                typing: true,
                closing: true,
            }),
            RowState::Closing
        );
    }
}
