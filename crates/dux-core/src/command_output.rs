//! What a failed git or `gh` command printed, made fit for a status sentence.
//!
//! An error carries the whole output; a status keeps the lines that give the
//! reason, drops git's advice and cuts past [`STATUS_OUTPUT_CHARS`], and the
//! status builder writes the whole output to dux.log.

use std::path::{Path, PathBuf};

use crate::prose::Prose;

/// How many characters of a command's output a status carries before it is cut.
pub const STATUS_OUTPUT_CHARS: usize = 300;

/// What a status says in place of the output it cut.
pub(crate) const CUT_NOTE: &str = "\u{2026} (the full output is in dux.log)";

/// `raw` without git's advice: `hint:` lines dropped, `error:` and `fatal:`
/// taken off each line and after a colon inside one, and the lines joined on
/// one line. Nothing is cut.
#[must_use]
pub fn tidy(raw: &str) -> String {
    let mut joined = String::new();
    for line in raw.lines() {
        let line = line.trim();
        if line.is_empty() || line.starts_with("hint:") {
            continue;
        }
        let line = without_git_prefixes(line);
        if line.is_empty() {
            continue;
        }
        if !joined.is_empty() {
            joined.push_str(if joined.ends_with(['.', '!', '?', ':', ';', ',']) {
                " "
            } else {
                "; "
            });
        }
        joined.push_str(&line);
    }
    joined
}

/// `line` with every `error:` and `fatal:` that starts it, or follows a colon
/// inside it, taken off.
fn without_git_prefixes(line: &str) -> String {
    const PREFIXES: [&str; 2] = ["error:", "fatal:"];
    let mut rest = line;
    while let Some(stripped) = PREFIXES.iter().find_map(|prefix| rest.strip_prefix(prefix)) {
        rest = stripped.trim_start();
    }
    let mut out = rest.to_string();
    for prefix in PREFIXES {
        let inside = format!(": {prefix} ");
        while let Some(at) = out.find(&inside) {
            out.replace_range(at..at + inside.len(), ": ");
        }
    }
    out
}

/// `text` as a status carries it: cut past [`STATUS_OUTPUT_CHARS`] characters
/// with a note naming dux.log, and no full stop at the end, so the sentence
/// around it places its own.
fn cut(text: &str) -> String {
    if text.chars().count() > STATUS_OUTPUT_CHARS {
        let kept: String = text.chars().take(STATUS_OUTPUT_CHARS).collect();
        let kept = kept.trim_end_matches(|c: char| c.is_whitespace() || ".,;:".contains(c));
        return format!("{kept}{CUT_NOTE}");
    }
    cut_free(text)
}

/// `raw` as a status carries it: [`tidy`], then cut past
/// [`STATUS_OUTPUT_CHARS`] characters with a note naming dux.log, with no full
/// stop at the end. Empty when the command printed nothing but advice.
#[must_use]
pub fn for_status(raw: &str) -> String {
    cut(&tidy(raw))
}

/// `text` closed by exactly one full stop, or left as it is when it already ends
/// a sentence with `!` or `?`.
#[must_use]
pub fn sentence(text: &str) -> String {
    let text = text.trim_end_matches(|c: char| c == '.' || c.is_whitespace());
    if text.ends_with(['!', '?']) {
        text.to_string()
    } else {
        format!("{text}.")
    }
}

/// A command that failed: dux's words for which one, the repository or folder
/// it ran in, and everything it printed.
///
/// Its text is the lead and the whole output as the command printed it; a
/// status shows the output tidied and cut by [`Self::status`].
#[derive(Debug)]
pub struct CommandFailed {
    lead: Prose,
    place: PathBuf,
    output: String,
}

impl CommandFailed {
    /// `lead` says which command failed; `output` is everything it printed.
    pub fn new(lead: impl Into<Prose>, place: impl AsRef<Path>, output: &str) -> Self {
        Self {
            lead: lead.into(),
            place: place.as_ref().to_path_buf(),
            output: output.trim_end().to_string(),
        }
    }

    /// Everything the command printed.
    pub fn output(&self) -> &str {
        &self.output
    }

    /// The lead, then the output as `show` words it.
    fn worded(&self, show: impl Fn(&str) -> String) -> Prose {
        let said = show(&self.output);
        if said.is_empty() {
            self.lead.clone()
        } else {
            self.lead.clone().text(": ").text(said)
        }
    }

    /// The lead, then the output as a status carries it, with every word passed
    /// through `redact` before anything is cut. The whole output goes to dux.log.
    pub fn status(&self, redact: &dyn Fn(&str) -> String) -> Prose {
        crate::logger::warn(&format!(
            "{} (in {}); what it printed: {}",
            self.lead.plain(),
            self.place.display(),
            self.output
        ));
        redact_words(&self.worded(|raw| for_status(&redact(raw))), redact)
    }

    /// [`Self::status`] with nothing cut and nothing logged, for what a record keeps.
    pub fn uncut(&self, redact: &dyn Fn(&str) -> String) -> Prose {
        redact_words(&self.worded(|raw| cut_free(&tidy(&redact(raw)))), redact)
    }
}

/// `text` with no full stop at the end, as [`cut`] leaves a short one.
fn cut_free(text: &str) -> String {
    text.trim_end_matches(|c: char| c == '.' || c.is_whitespace())
        .to_string()
}

/// `prose` with `redact` applied to every word and name.
pub(crate) fn redact_words(prose: &Prose, redact: &dyn Fn(&str) -> String) -> Prose {
    Prose::from_segments(prose.segments().iter().map(|segment| match segment {
        crate::prose::ProseSegment::Text(text) => crate::prose::ProseSegment::Text(redact(text)),
        crate::prose::ProseSegment::Name { name, quoted } => crate::prose::ProseSegment::Name {
            name: redact(name),
            quoted: *quoted,
        },
    }))
}

impl std::fmt::Display for CommandFailed {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.worded(str::to_string).plain())
    }
}

impl std::error::Error for CommandFailed {}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn advice_goes_prefixes_go_and_the_reason_lines_stay_on_one_line() {
        let raw = "error: failed to push some refs to 'origin'\n\
                   hint: Updates were rejected because the tip of your current branch is behind\n\
                   hint: its remote counterpart.\n\
                   fatal: the remote end hung up unexpectedly\n";
        assert_eq!(
            for_status(raw),
            "failed to push some refs to 'origin'; the remote end hung up unexpectedly"
        );
    }

    #[test]
    fn a_prefix_inside_a_line_goes_too() {
        assert_eq!(
            tidy("git branch rename failed: fatal: a branch named 'x' already exists"),
            "git branch rename failed: a branch named 'x' already exists"
        );
    }

    #[test]
    fn long_output_is_cut_by_characters_and_names_the_log() {
        let raw = "é".repeat(STATUS_OUTPUT_CHARS * 2);
        let shown = for_status(&raw);
        assert!(shown.ends_with(CUT_NOTE), "{shown}");
        assert_eq!(
            shown.chars().count(),
            STATUS_OUTPUT_CHARS + CUT_NOTE.chars().count()
        );
        assert_eq!(tidy(&raw), raw, "the tidy alone cuts nothing");
    }

    /// The lead is dux's own words and takes nothing from the output's budget.
    #[test]
    fn a_failed_command_s_status_cuts_only_its_output() {
        let lead = "l".repeat(STATUS_OUTPUT_CHARS);
        let output = format!(
            "hint: advice\nfatal: {}",
            "o".repeat(STATUS_OUTPUT_CHARS * 2)
        );
        let failed = CommandFailed::new(lead.as_str(), Path::new("/repo"), &output);
        let same = |text: &str| text.to_string();

        let shown = failed.status(&same).plain();
        let kept = failed.uncut(&same).plain();

        assert_eq!(
            shown,
            format!("{lead}: {}{CUT_NOTE}", "o".repeat(STATUS_OUTPUT_CHARS))
        );
        assert_eq!(
            kept,
            format!("{lead}: {}", "o".repeat(STATUS_OUTPUT_CHARS * 2))
        );
        assert_eq!(failed.to_string(), format!("{lead}: {output}"));
    }

    #[test]
    fn a_sentence_around_the_output_ends_in_one_full_stop() {
        let shown = for_status("fatal: Not possible to fast-forward, aborting.\n");
        assert_eq!(
            sentence(&format!("Pull failed: {shown}")),
            "Pull failed: Not possible to fast-forward, aborting."
        );
        assert_eq!(sentence("Done already.."), "Done already.");
    }
}
