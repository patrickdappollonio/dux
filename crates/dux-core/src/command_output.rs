//! What a failed git or `gh` command printed, made fit for a status sentence.
//!
//! A [`CommandFailed`] carries the whole output. Wherever its text is shown,
//! formatted or built into a status, it keeps the lines that give the reason,
//! drops git's advice and cuts past [`STATUS_OUTPUT_CHARS`], and the first time
//! it is shown so the whole output goes to dux.log. Inside
//! [`with_whole_output`] it is written whole, for an operation record.

use std::cell::Cell;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};

use crate::prose::Prose;

thread_local! {
    /// Set while [`with_whole_output`] runs on this thread.
    static WHOLE_OUTPUT: Cell<bool> = const { Cell::new(false) };
}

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

/// What `build` returns with every [`CommandFailed`] it formats written with
/// its whole output, tidied, and nothing logged: what an operation record keeps.
pub fn with_whole_output<R>(build: impl FnOnce() -> R) -> R {
    /// Puts the thread's mode back however `build` ends.
    struct Restore(bool);
    impl Drop for Restore {
        fn drop(&mut self) {
            WHOLE_OUTPUT.with(|whole| whole.set(self.0));
        }
    }
    let _restore = Restore(WHOLE_OUTPUT.with(|whole| whole.replace(true)));
    build()
}

/// `format!` run inside [`with_whole_output`]: for a log line, so that a failed
/// command it names is written whole in that line and nowhere else.
#[macro_export]
macro_rules! format_whole {
    ($($arg:tt)*) => {
        $crate::command_output::with_whole_output(|| ::std::format!($($arg)*))
    };
}

/// What each subject's last failure said, so a failure that repeats every
/// round of a poller is written to dux.log once: again only when what it says
/// changes, or when it comes back after the subject was read well.
#[derive(Debug)]
pub struct RepeatedFailures<K> {
    last: std::collections::HashMap<K, String>,
}

impl<K> Default for RepeatedFailures<K> {
    fn default() -> Self {
        Self {
            last: std::collections::HashMap::new(),
        }
    }
}

impl<K: std::hash::Hash + Eq> RepeatedFailures<K> {
    /// Record that `subject` failed saying `said`; `true` unless that is what its last failure said.
    pub fn failed(&mut self, subject: K, said: &str) -> bool {
        match self.last.get_mut(&subject) {
            Some(last) if last == said => false,
            Some(last) => {
                said.clone_into(last);
                true
            }
            None => {
                self.last.insert(subject, said.to_string());
                true
            }
        }
    }

    /// Record that `subject` was read well.
    pub fn recovered(&mut self, subject: &K) {
        self.last.remove(subject);
    }

    /// Everything a failure is remembered about.
    pub(crate) fn subjects(&self) -> Vec<K>
    where
        K: Clone,
    {
        self.last.keys().cloned().collect()
    }

    /// Forget every subject but `keep` for which `gone` holds.
    pub fn forget_gone_except(&mut self, keep: &K, gone: impl Fn(&K) -> bool) {
        self.last
            .retain(|subject, _| subject == keep || !gone(subject));
    }
}

/// `prose` closed by a full stop, unless it already ends a sentence.
pub(crate) fn closed(prose: Prose) -> Prose {
    if prose.plain().ends_with(['.', '!', '?']) {
        prose
    } else {
        prose.text(".")
    }
}

/// Where a failed command ran, as its log line names it.
#[derive(Debug)]
enum Place {
    /// A git command, in a repository or worktree folder.
    Folder(PathBuf),
    /// A `gh` command, about a repository on the forge, as `owner/name`.
    Repository(String),
}

impl std::fmt::Display for Place {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Folder(path) => write!(f, "in {}", path.display()),
            Self::Repository(name) => write!(f, "for repository {name}"),
        }
    }
}

/// A command that failed: dux's words for which one, the folder or repository
/// it ran for, and everything it printed.
///
/// Its text, however it is formatted, is the lead and the output as a status
/// shows it: tidied and cut. [`Self::output`] and [`with_whole_output`] give the
/// whole of it.
#[derive(Debug)]
pub struct CommandFailed {
    lead: Prose,
    place: Place,
    output: String,
    /// Whether the whole output is in dux.log already.
    logged: AtomicBool,
}

impl CommandFailed {
    /// `lead` says which command failed; `output` is everything it printed.
    pub fn new(lead: impl Into<Prose>, place: impl AsRef<Path>, output: &str) -> Self {
        Self::at(lead, Place::Folder(place.as_ref().to_path_buf()), output)
    }

    /// [`Self::new`] for a `gh` command about `repository` (`owner/name`).
    pub fn for_repository(lead: impl Into<Prose>, repository: &str, output: &str) -> Self {
        Self::at(lead, Place::Repository(repository.to_string()), output)
    }

    fn at(lead: impl Into<Prose>, place: Place, output: &str) -> Self {
        Self {
            lead: lead.into(),
            place,
            output: output.trim_end().to_string(),
            logged: AtomicBool::new(false),
        }
    }

    /// Everything the command printed.
    pub fn output(&self) -> &str {
        &self.output
    }

    /// Writes the whole output to dux.log, unless it is there already.
    pub(crate) fn log_whole(&self) {
        if self.logged.swap(true, Ordering::Relaxed) {
            return;
        }
        crate::logger::warn(&format!(
            "{} ({}); what it printed: {}",
            self.lead.plain(),
            self.place,
            self.output
        ));
    }

    /// [`Self::log_whole`] for output about to be shown in place of this error,
    /// when what is shown is less than the command printed.
    pub(crate) fn log_whole_if_shown_short(&self) {
        if self.shown_short() {
            self.log_whole();
        }
    }

    /// Whether a status shows less of the output than the command printed.
    fn shown_short(&self) -> bool {
        let tidied = tidy(&self.output);
        tidied != self.output || tidied.chars().count() > STATUS_OUTPUT_CHARS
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
    /// through `redact` before anything is cut. When that is less than the
    /// command printed, the whole output goes to dux.log. Inside
    /// [`with_whole_output`], [`Self::uncut`].
    pub fn status(&self, redact: &dyn Fn(&str) -> String) -> Prose {
        if WHOLE_OUTPUT.with(Cell::get) {
            return self.uncut(redact);
        }
        self.log_whole_if_shown_short();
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
        f.write_str(&self.status(&str::to_string).plain())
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
        assert_eq!(
            failed.to_string(),
            shown,
            "formatting the error shows the same"
        );
        assert_eq!(with_whole_output(|| failed.to_string()), kept);
        assert_eq!(failed.output(), output, "the error keeps every word");
    }

    /// However often the error is shown, its whole output reaches dux.log
    /// once, naming where the command ran.
    #[test]
    fn a_shown_failure_logs_its_whole_output_once() {
        let output = format!(
            "hint: advice\nfatal: {}",
            "o".repeat(STATUS_OUTPUT_CHARS * 2)
        );
        let failed = CommandFailed::new("git add failed", Path::new("/repo"), &output);
        let same = |text: &str| text.to_string();

        let ((), shown) = crate::logger::capture_for_test(|| {
            let _ = failed.to_string();
            let _ = format!(
                "{:#}",
                anyhow::Error::msg("outer").context(failed.to_string())
            );
        });
        let ((), again) = crate::logger::capture_for_test(|| {
            let _ = failed.status(&same);
            let _ = with_whole_output(|| failed.to_string());
        });

        let whole: Vec<&String> = shown
            .iter()
            .filter(|line| line.contains(&"o".repeat(STATUS_OUTPUT_CHARS * 2)))
            .collect();
        assert_eq!(whole.len(), 1, "{shown:#?}");
        assert!(whole[0].contains("/repo"), "{}", whole[0]);
        assert!(again.is_empty(), "written twice: {again:#?}");
    }

    /// Output a person sees as git printed it says nothing new in dux.log, and a
    /// failure formatted only for a record writes nothing.
    #[test]
    fn a_failure_shown_whole_or_never_shown_writes_nothing() {
        let short = CommandFailed::new("git add failed", Path::new("/repo"), "no such path");
        let long = CommandFailed::new(
            "git add failed",
            Path::new("/repo"),
            &format!("fatal: {}", "o".repeat(STATUS_OUTPUT_CHARS * 2)),
        );

        let ((), lines) = crate::logger::capture_for_test(|| {
            assert_eq!(short.to_string(), "git add failed: no such path");
            let _ = with_whole_output(|| long.to_string());
        });

        assert!(lines.is_empty(), "{lines:#?}");
    }

    /// A gh failure names the repository it asked about as a repository.
    #[test]
    fn a_gh_failure_s_log_names_its_repository() {
        let failed = CommandFailed::for_repository(
            "Failed to resolve PR #7",
            "acme/widget",
            &format!("error: {}", "o".repeat(STATUS_OUTPUT_CHARS * 2)),
        );

        let ((), lines) = crate::logger::capture_for_test(|| {
            let _ = failed.to_string();
        });

        assert_eq!(lines.len(), 1, "{lines:#?}");
        assert!(lines[0].contains("repository acme/widget"), "{}", lines[0]);
        assert!(!lines[0].contains("(in acme/widget)"), "{}", lines[0]);
    }

    #[test]
    fn a_sentence_closes_after_cut_output_without_a_stop_after_a_question() {
        assert_eq!(
            closed(Prose::new().text("Is it there?")).plain(),
            "Is it there?"
        );
        assert_eq!(closed(Prose::new().text("It is not")).plain(), "It is not.");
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
