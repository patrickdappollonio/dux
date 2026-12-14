//! What a failed git or `gh` command printed, made fit for a status sentence.
//!
//! A status keeps the lines that give the reason and drops git's advice, on one
//! line and cut past [`STATUS_OUTPUT_CHARS`]; the whole output goes to dux.log.

/// How many characters of a command's output a status carries before it is cut.
pub const STATUS_OUTPUT_CHARS: usize = 300;

/// What a status says in place of the output it cut.
const CUT_NOTE: &str = "\u{2026} (the full output is in dux.log)";

/// `raw` as a status carries it: `hint:` lines dropped, `error:` and `fatal:`
/// taken off each line, the lines joined on one line, cut past
/// [`STATUS_OUTPUT_CHARS`] characters with a note naming dux.log, and no full
/// stop at the end, so the sentence around it places its own. Empty when the
/// command printed nothing but advice.
#[must_use]
pub fn for_status(raw: &str) -> String {
    let mut joined = String::new();
    for line in raw.lines() {
        let line = line.trim();
        if line.is_empty() || line.starts_with("hint:") {
            continue;
        }
        let line = line
            .strip_prefix("error:")
            .or_else(|| line.strip_prefix("fatal:"))
            .map_or(line, str::trim_start);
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
        joined.push_str(line);
    }
    if joined.chars().count() > STATUS_OUTPUT_CHARS {
        let cut: String = joined.chars().take(STATUS_OUTPUT_CHARS).collect();
        let cut = cut.trim_end_matches(|c: char| c.is_whitespace() || ".,;:".contains(c));
        return format!("{cut}{CUT_NOTE}");
    }
    joined
        .trim_end_matches(|c: char| c == '.' || c.is_whitespace())
        .to_string()
}

/// [`for_status`] of what `command` printed when it failed, with the whole of it
/// written to dux.log first.
#[must_use]
pub fn logged(command: &str, raw: &str) -> String {
    crate::logger::warn(&format!(
        "{command} failed; what it printed: {}",
        raw.trim_end()
    ));
    for_status(raw)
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
    fn long_output_is_cut_by_characters_and_names_the_log() {
        let raw = "é".repeat(STATUS_OUTPUT_CHARS * 2);
        let shown = for_status(&raw);
        assert!(shown.ends_with(CUT_NOTE), "{shown}");
        assert_eq!(
            shown.chars().count(),
            STATUS_OUTPUT_CHARS + CUT_NOTE.chars().count()
        );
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
