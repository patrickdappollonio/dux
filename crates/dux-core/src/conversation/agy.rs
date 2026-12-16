//! How dux starts and follows Antigravity conversations. Not tracked yet: until this
//! CLI's own change lands, a provider running it runs as configured.

use super::{ConversationId, MissingWording};

/// Whether dux keeps Antigravity's conversations.
pub(super) const TRACKED: bool = false;

/// Whether an agent that ran it before continues its earlier conversation once.
pub(super) const CONTINUES_FROM_BEFORE: bool = true;

/// Whether dux chooses a new conversation's id.
pub(super) const PICKS_ID: bool = false;

/// `resume_args` that are the plain "continue".
pub(super) const PLAIN_CONTINUE: &[&[&str]] = &[];

/// What Antigravity says when a conversation does not open, and how dux words it.
pub(super) const SENTENCES: &[(&str, MissingWording)] = &[];

pub(super) fn create_args(_id: Option<&ConversationId>) -> Vec<String> {
    Vec::new()
}

pub(super) fn reopen_args(_id: &ConversationId) -> Vec<String> {
    Vec::new()
}

pub(super) fn resume_command_args(_id: &ConversationId) -> Vec<String> {
    Vec::new()
}

pub(super) fn launch_variables(_secret: &str) -> Vec<(String, String)> {
    Vec::new()
}

pub(super) fn untracking_arg(_args: &[String]) -> Option<super::UntrackingArg> {
    None
}

pub(super) fn helper_answer(
    _input: &serde_json::Value,
    _env: &super::helper::HelperEnv,
) -> super::helper::HelperAnswer {
    super::helper::HelperAnswer::default()
}
