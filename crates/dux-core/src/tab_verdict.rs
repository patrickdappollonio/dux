//! Why a tab's last run ended, so the dormant card can say what happened.
//!
//! Memory-only, cleared when a launch is dispatched or by a deliberate teardown
//! through `Engine::clear_tab_runtime`; both surfaces word the card from here.

use std::sync::OnceLock;
use std::time::Instant;

static RUN_CLOCK_EPOCH: OnceLock<Instant> = OnceLock::new();

fn run_clock_epoch() -> Instant {
    *RUN_CLOCK_EPOCH.get_or_init(Instant::now)
}

/// Whole seconds on this process's run clock: monotonic, and meaningful only
/// against another reading of the same run.
pub fn run_clock_seconds() -> u64 {
    run_clock_epoch().elapsed().as_secs()
}

/// The run's final output is a tail a person reads on a card, not a log; a
/// stack trace is diagnosed in `dux.log`.
pub(crate) const VERDICT_EXCERPT_MAX_LINES: usize = 8;

/// Characters, never bytes, so a cut cannot panic inside one. Bounded so a
/// pathological line cannot ride the wire to every connected browser.
pub(crate) const VERDICT_EXCERPT_MAX_CHARS: usize = 200;

/// The exhaustive set of ways a tab's run can have ended badly, an enum so a
/// new ending is a compile error everywhere one is worded.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum TabRunEnding {
    /// The provider never started: the spawn itself failed, and this is what it
    /// said. Nothing ran, so there is no status and usually no output.
    LaunchFailed {
        /// What the spawn said.
        error: String,
    },
    /// The child was reaped and its status was non-zero.
    ExitedWithStatus {
        /// The exit status.
        status: u32,
    },
    /// The child's PTY ended without dux seeing a status: a read error, or a
    /// child that closed its descriptors and was never reapable.
    ExitedUnknownStatus,
    /// The child exited cleanly inside [`crate::engine::RAPID_EXIT_WINDOW`] with
    /// nobody sending input, which dux reads as a provider that never came up.
    RapidCleanExit,
    /// A reopen of the tab's conversation ended before it opened. dux keeps the
    /// record and starts nothing by itself.
    ConversationMissing {
        /// How dux words it, chosen by what the CLI said.
        wording: crate::conversation::MissingWording,
    },
    /// Nothing started, because the conversation is in another tab's way.
    ConversationBlocked {
        /// What is in the way.
        blocked: crate::conversation::Blocked,
    },
}

impl TabRunEnding {
    /// The stable wire spelling, matched exhaustively so a new variant must choose one.
    pub(crate) fn wire_kind(&self) -> &'static str {
        match self {
            TabRunEnding::LaunchFailed { .. } => "launch_failed",
            TabRunEnding::ExitedWithStatus { .. } => "exited",
            TabRunEnding::ExitedUnknownStatus => "exited_unknown",
            TabRunEnding::RapidCleanExit => "rapid_clean_exit",
            TabRunEnding::ConversationMissing { .. } => "conversation_missing",
            TabRunEnding::ConversationBlocked { .. } => "conversation_blocked",
        }
    }

    /// The exit status, for the one ending that has one.
    pub fn status(&self) -> Option<u32> {
        match self {
            TabRunEnding::ExitedWithStatus { status } => Some(*status),
            TabRunEnding::LaunchFailed { .. }
            | TabRunEnding::ExitedUnknownStatus
            | TabRunEnding::RapidCleanExit
            | TabRunEnding::ConversationMissing { .. }
            | TabRunEnding::ConversationBlocked { .. } => None,
        }
    }

    /// Whether the card offers to start a new conversation: the tab's own one
    /// did not open, or another tab has it.
    pub fn offers_new_conversation(&self) -> bool {
        match self {
            TabRunEnding::ConversationMissing { .. } | TabRunEnding::ConversationBlocked { .. } => {
                true
            }
            TabRunEnding::LaunchFailed { .. }
            | TabRunEnding::ExitedWithStatus { .. }
            | TabRunEnding::ExitedUnknownStatus
            | TabRunEnding::RapidCleanExit => false,
        }
    }

    /// The spawn error, for the one ending that has one.
    pub fn error(&self) -> Option<&str> {
        match self {
            TabRunEnding::LaunchFailed { error } => Some(error.as_str()),
            TabRunEnding::ExitedWithStatus { .. }
            | TabRunEnding::ExitedUnknownStatus
            | TabRunEnding::RapidCleanExit
            | TabRunEnding::ConversationMissing { .. }
            | TabRunEnding::ConversationBlocked { .. } => None,
        }
    }
}

/// What a tab's LAST run did, recorded at the moment the run ended.
#[derive(Clone, Debug)]
pub struct TabRunVerdict {
    /// How the run ended.
    pub ending: TabRunEnding,
    /// Monotonic: a wall clock can step backwards under an NTP correction.
    pub(crate) ended_at: Instant,
    /// The last visible non-blank lines the run had on screen, captured when the
    /// run ended and never topped up later.
    pub excerpt: Vec<String>,
}

impl TabRunVerdict {
    /// A verdict on a run ending now, with the lines it left on screen.
    pub fn new(ending: TabRunEnding, excerpt: Vec<String>) -> Self {
        // Started first, so the run clock cannot begin after a run it dates.
        run_clock_epoch();
        Self {
            ending,
            ended_at: Instant::now(),
            excerpt,
        }
    }

    /// How many whole seconds ago the run ended.
    pub fn ended_seconds_ago(&self) -> u64 {
        self.ended_at.elapsed().as_secs()
    }

    /// When the run ended, in whole seconds on [`run_clock_seconds`]'s clock.
    pub fn ended_at_run_clock(&self) -> u64 {
        self.ended_at
            .saturating_duration_since(run_clock_epoch())
            .as_secs()
    }
}

/// The tail of a run's visible output, non-blank and char-cut: a failing CLI says
/// why on its way out, and provider output is arbitrary UTF-8.
pub(crate) fn verdict_excerpt(text: &str) -> Vec<String> {
    let lines: Vec<&str> = text
        .lines()
        .map(str::trim_end)
        .filter(|line| !line.trim().is_empty())
        .collect();
    let start = lines.len().saturating_sub(VERDICT_EXCERPT_MAX_LINES);
    lines[start..]
        .iter()
        .map(|line| crate::device_label::truncate_chars(line, VERDICT_EXCERPT_MAX_CHARS))
        .collect()
}

/// The sentence lands on a status line or a toast, so the quote keeps the
/// refusal and its remedy, not the whole excerpt.
pub(crate) const RESUME_REFUSAL_QUOTED_LINES: usize = 2;

/// The warning both surfaces raise when a resume run was refused: the provider's
/// own last lines, quoted, followed by `remedy`, the surface's closing sentence.
///
/// `None` when there is nothing to quote.
pub fn refused_resume_warning(
    agent_label: &str,
    excerpt: &[String],
    remedy: &str,
) -> Option<crate::status_text::StatusText> {
    let start = excerpt.len().saturating_sub(RESUME_REFUSAL_QUOTED_LINES);
    let quote = excerpt[start..]
        .iter()
        .map(|line| line.trim())
        .filter(|line| !line.is_empty())
        .collect::<Vec<_>>()
        .join(" ");
    if quote.is_empty() {
        return None;
    }
    // The excerpt caps each line; the joined quote is capped again so the quoted
    // lines cannot double the budget on their way to a toast.
    let quote = crate::device_label::truncate_chars(&quote, VERDICT_EXCERPT_MAX_CHARS);
    // Both ends of the quote are marked where cut: the reader has no other way
    // to know the provider said more.
    let head = if excerpt.len() > RESUME_REFUSAL_QUOTED_LINES {
        "\u{2026} "
    } else {
        ""
    };
    // A quote that ended its own sentence is left as the provider wrote it;
    // anything else was cut, so dux marks it with an ellipsis rather than
    // claiming the provider finished.
    let tail = if quote.ends_with(['.', '!', '?', '\u{2026}']) {
        ""
    } else {
        "\u{2026}"
    };
    Some(crate::status_text![
        "Agent ",
        q(agent_label),
        format!(
            " could not resume its previous session; the provider said: \
         {}{}{} {}",
            head, quote, tail, remedy
        )
    ])
}

/// A coarse, prose-shaped age ("about 2 minutes ago") for a sentence, not the
/// compact form the agent list uses.
pub(crate) fn humanize_age_ago(seconds: u64) -> String {
    const MINUTE: u64 = 60;
    const HOUR: u64 = 60 * MINUTE;
    const DAY: u64 = 24 * HOUR;
    match seconds {
        s if s < 45 => "moments ago".to_string(),
        s if s < 90 => "about a minute ago".to_string(),
        // Boundaries use the rounded value, or 59.5 minutes prints "about 60 minutes ago".
        s if s < HOUR - MINUTE / 2 => format!("about {} minutes ago", (s + MINUTE / 2) / MINUTE),
        s if s < 90 * MINUTE => "about an hour ago".to_string(),
        s if s < DAY - HOUR / 2 => format!("about {} hours ago", (s + HOUR / 2) / HOUR),
        s if s < 36 * HOUR => "about a day ago".to_string(),
        s => format!("about {} days ago", (s + DAY / 2) / DAY),
    }
}

/// A duration in words for a sentence, with small numbers spelled: the rapid-exit
/// window is a constant, so no sentence spells its value out by hand.
fn spell_seconds(seconds: u64) -> String {
    const WORDS: [&str; 11] = [
        "zero", "one", "two", "three", "four", "five", "six", "seven", "eight", "nine", "ten",
    ];
    let unit = if seconds == 1 { "second" } else { "seconds" };
    match usize::try_from(seconds)
        .ok()
        .and_then(|index| WORDS.get(index))
    {
        Some(word) => format!("{word} {unit}"),
        None => format!("{seconds} {unit}"),
    }
}

/// [`ending_sentence`] as prose, so a name in it is a chip.
pub fn ending_prose(ending: &TabRunEnding, seconds_ago: u64) -> crate::prose::Prose {
    match ending {
        TabRunEnding::ConversationBlocked { blocked } => blocked.sentence(),
        TabRunEnding::LaunchFailed { .. }
        | TabRunEnding::ExitedWithStatus { .. }
        | TabRunEnding::ExitedUnknownStatus
        | TabRunEnding::RapidCleanExit
        | TabRunEnding::ConversationMissing { .. } => {
            crate::prose::Prose::new().text(ending_sentence(ending, seconds_ago))
        }
    }
}

/// The one sentence both dormant cards print about how the last run ended,
/// neutral about blame: dux says what it observed, never that anything crashed.
pub fn ending_sentence(ending: &TabRunEnding, seconds_ago: u64) -> String {
    let age = humanize_age_ago(seconds_ago);
    match ending {
        TabRunEnding::ConversationMissing { wording } => {
            let why = match wording {
                crate::conversation::MissingWording::Gone => "the CLI says it does not exist",
                crate::conversation::MissingWording::OpenElsewhere => {
                    "the CLI says it is open somewhere else"
                }
                // The CLI did not say the conversation is missing, so dux says
                // only what it saw: the run ended first.
                crate::conversation::MissingWording::DidNotOpen => {
                    return format!(
                        "Its last run ended {age} before this tab's conversation opened, so dux \
                         kept the conversation and started nothing. Its last output says what \
                         happened; try again, or start a new conversation."
                    );
                }
            };
            format!(
                "This tab's conversation could not be reopened {age}: {why}. dux kept it and started \
                 nothing; try again, or start a new conversation."
            )
        }
        TabRunEnding::ConversationBlocked { blocked } => blocked.sentence().plain(),
        TabRunEnding::LaunchFailed { error } => {
            format!("Its last run could not be launched {age}: {error}")
        }
        TabRunEnding::ExitedWithStatus { status } => format!(
            "Its last run exited with status {status} {age}, so dux didn't start it again on its own."
        ),
        TabRunEnding::ExitedUnknownStatus => format!(
            "Its last run exited with an unknown status {age}, so dux didn't start it again on its own."
        ),
        TabRunEnding::RapidCleanExit => {
            let window = spell_seconds(crate::engine::RAPID_EXIT_WINDOW.as_secs());
            format!(
                "Its last run ended {age} in under {window} with status 0, which dux treats as a run that never came up."
            )
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A stand-in for a surface's own closing sentence.
    const REMEDY: &str = "Open the agent to see the full output, or start a fresh session.";

    #[test]
    fn the_excerpt_keeps_the_tail_not_the_head() {
        let text = (1..=20)
            .map(|n| format!("line {n}"))
            .collect::<Vec<_>>()
            .join("\n");
        let excerpt = verdict_excerpt(&text);
        assert_eq!(excerpt.len(), VERDICT_EXCERPT_MAX_LINES);
        assert_eq!(
            excerpt.first().map(String::as_str),
            Some("line 13"),
            "a failing CLI says why on its way OUT, so the tail is the part worth keeping"
        );
        assert_eq!(excerpt.last().map(String::as_str), Some("line 20"));
    }

    #[test]
    fn the_excerpt_drops_blank_lines_and_cuts_long_ones_by_character() {
        let long: String = "\u{4e2d}".repeat(400);
        let excerpt = verdict_excerpt(&format!("first\n\n   \n{long}"));
        assert_eq!(excerpt.len(), 2, "blank and whitespace-only lines are gone");
        assert_eq!(excerpt[0], "first");
        assert_eq!(
            excerpt[1].chars().count(),
            VERDICT_EXCERPT_MAX_CHARS,
            "the cut counts characters; a byte cut would have panicked inside one"
        );
        assert!(excerpt[1].ends_with('\u{2026}'));
    }

    #[test]
    fn ages_read_as_prose() {
        assert_eq!(humanize_age_ago(0), "moments ago");
        assert_eq!(humanize_age_ago(44), "moments ago");
        assert_eq!(humanize_age_ago(45), "about a minute ago");
        assert_eq!(humanize_age_ago(120), "about 2 minutes ago");
        assert_eq!(humanize_age_ago(3599), "about an hour ago");
        assert_eq!(humanize_age_ago(7200), "about 2 hours ago");
        assert_eq!(humanize_age_ago(86_400), "about a day ago");
        assert_eq!(humanize_age_ago(3 * 86_400), "about 3 days ago");
    }

    #[test]
    fn every_ending_words_itself_with_its_age() {
        assert_eq!(
            ending_sentence(&TabRunEnding::ExitedWithStatus { status: 1 }, 120),
            "Its last run exited with status 1 about 2 minutes ago, so dux didn't start it again on its own."
        );
        assert_eq!(
            ending_sentence(&TabRunEnding::ExitedUnknownStatus, 0),
            "Its last run exited with an unknown status moments ago, so dux didn't start it again on its own."
        );
        assert_eq!(
            ending_sentence(
                &TabRunEnding::LaunchFailed {
                    error: "no such file".to_string()
                },
                0
            ),
            "Its last run could not be launched moments ago: no such file"
        );
        assert_eq!(
            ending_sentence(&TabRunEnding::RapidCleanExit, 120),
            "Its last run ended about 2 minutes ago in under five seconds with status 0, which dux treats as a run that never came up."
        );
    }

    /// dux says a conversation could not be reopened only when the CLI's own
    /// words say so; any other failed run ended before it opened.
    #[test]
    fn a_failed_reopen_claims_only_what_the_cli_said() {
        use crate::conversation::MissingWording;
        let sentence = |wording| ending_sentence(&TabRunEnding::ConversationMissing { wording }, 0);
        assert_eq!(
            sentence(MissingWording::Gone),
            "This tab's conversation could not be reopened moments ago: the CLI says it does \
             not exist. dux kept it and started nothing; try again, or start a new conversation."
        );
        assert!(
            sentence(MissingWording::OpenElsewhere).contains(
                "could not be reopened moments ago: the CLI says it is open somewhere else"
            )
        );
        assert_eq!(
            sentence(MissingWording::DidNotOpen),
            "Its last run ended moments ago before this tab's conversation opened, so dux kept \
             the conversation and started nothing. Its last output says what happened; try \
             again, or start a new conversation."
        );
    }

    /// The window in the sentence IS the constant, so tuning
    /// `RAPID_EXIT_WINDOW` cannot leave the card telling users a stale number.
    #[test]
    fn the_rapid_window_sentence_is_built_from_the_constant() {
        let window = crate::engine::RAPID_EXIT_WINDOW.as_secs();
        assert_eq!(spell_seconds(window), "five seconds", "today's value");
        assert!(
            ending_sentence(&TabRunEnding::RapidCleanExit, 0)
                .contains(&format!("in under {}", spell_seconds(window))),
            "the sentence must quote the constant, not a hand-written number"
        );
        assert_eq!(spell_seconds(1), "one second");
        assert_eq!(spell_seconds(10), "ten seconds");
        assert_eq!(spell_seconds(11), "11 seconds");
    }

    #[test]
    fn a_refused_resume_quotes_the_provider_and_says_what_to_do() {
        let warning = refused_resume_warning(
            "feat/x",
            &[
                "Resuming your conversation.".to_string(),
                "Looking for a session to continue.".to_string(),
                "Found session 9f2 for this directory.".to_string(),
                "That session cannot be continued here.".to_string(),
                "Your most recent conversation is running in the background (session 9f2)."
                    .to_string(),
                "Use `claude agents` to find and attach to it.".to_string(),
            ],
            "Open the agent to see the full output, or start a fresh session.",
        )
        .expect("real provider output produces the refusal warning");
        assert_eq!(
            warning,
            "Agent \"feat/x\" could not resume its previous session; the provider said: \u{2026} \
             Your most recent conversation is running in the background (session 9f2). Use \
             `claude agents` to find and attach to it. Open the agent to see the full output, or \
             start a fresh session."
        );
    }

    /// Only the LAST couple of lines are quoted, so a screenful of banner does
    /// not ride into a status line, and the quote itself is capped by the same
    /// character budget the excerpt lines are. Both cuts are marked: the head
    /// one because the provider said more before these rows, the tail one
    /// because the budget stopped mid-sentence.
    #[test]
    fn the_refusal_quotes_the_tail_and_caps_it() {
        let excerpt: Vec<String> = (1..=6).map(|n| format!("line {n}")).collect();
        let warning = refused_resume_warning("feat/x", &excerpt, REMEDY).expect("a warning");
        assert!(
            warning.contains("said: \u{2026} line 5 line 6\u{2026}"),
            "only the last {RESUME_REFUSAL_QUOTED_LINES} lines are quoted, got {warning:?}"
        );
        assert!(!warning.contains("line 4"));

        let long = vec!["x".repeat(500)];
        let capped = refused_resume_warning("feat/x", &long, REMEDY).expect("a warning");
        assert!(
            capped.contains(&format!(
                "said: {}\u{2026} ",
                "x".repeat(VERDICT_EXCERPT_MAX_CHARS - 1)
            )),
            "one line is cut at the character budget, with no head mark, got {capped:?}"
        );
    }

    /// What the mark at the end of the quote means. A provider that finished its
    /// sentence is quoted verbatim; anything else was cut, by a wrapped terminal
    /// row or by the character cap, and an ellipsis is the honest mark for that.
    /// A full stop there would be dux finishing a sentence the provider did not.
    #[test]
    fn the_quote_ends_in_an_ellipsis_unless_the_provider_ended_its_own_sentence() {
        for finished in [
            "it is running.",
            "is it running?",
            "it is running!",
            "it is running\u{2026}",
        ] {
            let warning =
                refused_resume_warning("a", &[finished.to_string()], REMEDY).expect("a warning");
            assert!(
                warning.contains(&format!("said: {finished} Open")),
                "a finished sentence is quoted exactly as written, got {warning:?}"
            );
        }
        for cut in [
            "it is running,",
            "it is running;",
            "it is running-",
            "it is runnin",
            "attach to it:",
        ] {
            let warning =
                refused_resume_warning("a", &[cut.to_string()], REMEDY).expect("a warning");
            assert!(
                warning.contains(&format!("said: {cut}\u{2026} Open")),
                "a quote the row cut says it was cut, got {warning:?}"
            );
        }
    }

    /// Nothing to quote means nothing to say in the provider's words, so the
    /// caller keeps whatever wording it already had.
    #[test]
    fn a_refusal_with_nothing_to_quote_has_no_warning_of_its_own() {
        assert!(refused_resume_warning("feat/x", &[], REMEDY).is_none());
        assert!(refused_resume_warning("feat/x", &["   ".to_string()], REMEDY).is_none());
    }

    #[test]
    fn the_wire_kind_and_the_payload_agree_per_variant() {
        let launch = TabRunEnding::LaunchFailed {
            error: "boom".to_string(),
        };
        assert_eq!(launch.wire_kind(), "launch_failed");
        assert_eq!(launch.error(), Some("boom"));
        assert_eq!(launch.status(), None);

        let exited = TabRunEnding::ExitedWithStatus { status: 3 };
        assert_eq!(exited.wire_kind(), "exited");
        assert_eq!(exited.status(), Some(3));
        assert_eq!(exited.error(), None);

        assert_eq!(
            TabRunEnding::ExitedUnknownStatus.wire_kind(),
            "exited_unknown"
        );
        assert_eq!(TabRunEnding::RapidCleanExit.wire_kind(), "rapid_clean_exit");
    }
}
