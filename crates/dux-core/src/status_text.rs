//! A status sentence as the status line and the web's toasts need it: the plain
//! message every surface reads, plus the [`Prose`] behind it when the producer
//! built it from parts, so each name can become a chip on the web.

use std::borrow::Cow;
use std::fmt;

use crate::prose::{Prose, ProseSegment};

/// A status sentence: its plain spelling, and the prose it was built from when
/// it was built from parts.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct StatusText {
    message: String,
    /// `None` for a sentence that arrived as a finished string; when set, the
    /// parts always spell the message.
    prose: Option<Prose>,
    ask: Option<StatusAsk>,
    /// The sentence with every command output it cut kept whole, when it cut
    /// one; what an operation record keeps.
    uncut: Option<Box<Prose>>,
}

/// A question a refusal puts to the surface that shows it, or a command a
/// confirmation names, so the surface can offer the answer or the command where
/// the user is. The sentence still says everything in words.
#[derive(Clone, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum StatusAsk {
    /// Creating an agent from a pull request needs a review copy the user has
    /// not agreed to. `warned` is echoed back so the server can tell the
    /// agreement covered this copy and not a later one; `warning` is the
    /// warning alone, without the status sentence's command-line instructions.
    ///
    /// Boxed so the question costs a pointer on every status that never asks.
    ReviewCopy(Box<ReviewCopyAsk>),
    /// A worktree being deleted is kept because programs the delete did not
    /// start still have it as their current folder. The answers are to stop
    /// exactly those programs and delete the worktree, or to keep it.
    StopPrograms(Box<crate::folder_programs::StopProgramsAsk>),
    /// The sentence names a command the person runs outside dux, such as the
    /// one that opens a closed tab's conversation; the browser offers to copy it.
    CopyCommand {
        /// The command, as one line of shell.
        command: String,
    },
}

/// What a refusal for want of agreement to a review copy asks; see
/// [`StatusAsk::ReviewCopy`].
#[derive(Clone, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct ReviewCopyAsk {
    /// What the warning said, sent back with the agreement.
    pub warned: String,
    /// The warning alone, in parts.
    pub warning: Vec<ProseSegment>,
    /// The id the asking client gave the create, so it can tell this is the
    /// answer to that create and not to a later one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub request: Option<String>,
    /// The request came from the command line, which agrees with a flag.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub by_flag: bool,
    /// Set when a clone or an add made the project and stopped short of the
    /// agent for want of this answer: the project the agent goes in, so the
    /// surface can reopen New agent from PR for it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub project_id: Option<String>,
    /// The pull request that create was for, set with `project_id`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pull_request: Option<crate::pr_reference::PullRequestCloneTarget>,
}

/// Whether creating an agent from a pull request will need a review copy,
/// told before the project exists or the folder is added, so a surface can put
/// the question beside the button that would start it.
#[derive(Clone, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(tag = "state", rename_all = "snake_case")]
pub enum ReviewCopyOutlook {
    /// The branch can be used as it is.
    NotNeeded,
    /// Nothing available before the clone or the add can say. The question, if
    /// there is one, is asked after the project exists.
    Unknown,
    /// A copy will be needed.
    Needed {
        /// Why, as the word the warning begins with (`busy`, `diverged`,
        /// `unknown` or `holder-unknown`), so agreeing covers a copy for the
        /// same reason.
        reason: String,
        /// The pull request's own branch, which is left alone.
        branch: String,
        /// The branch the copy would be made on.
        copy_branch: String,
        /// The warning, in parts.
        warning: Vec<ProseSegment>,
    },
    /// A copy will be needed and every name it could take is taken, so nothing
    /// can be done until the user types another name for the agent.
    NoFreeName {
        /// Why a copy is needed, as the word a [`ReviewCopyAsk::warned`] begins with.
        reason: String,
        /// The pull request's own branch, which is left alone.
        branch: String,
        /// The refusal's sentence, in parts.
        message: Vec<ProseSegment>,
    },
}

impl StatusText {
    /// An empty structured sentence.
    pub fn new() -> Self {
        Self::from(Prose::new())
    }

    /// A finished string with no structure: what every unconverted site passes.
    pub fn plain(message: impl Into<String>) -> Self {
        Self {
            message: message.into(),
            prose: None,
            ask: None,
            uncut: None,
        }
    }

    /// Reassemble a sentence from its two halves. The parts are kept only when
    /// they spell the message, so a copy can never disagree with the terminal UI.
    pub fn from_parts(message: String, segments: Option<Vec<ProseSegment>>) -> Self {
        let prose = segments.map(Prose::from_segments).filter(|prose| {
            let spelled = prose.plain();
            let agrees = spelled == message;
            if !agrees {
                // The fallback hides the disagreement, so log it for a
                // developer: a producer upstream is wrong.
                crate::logger::debug(&format!(
                    "status parts do not spell their message, keeping the plain text: \
                     message {message:?}, parts spell {spelled:?}"
                ));
            }
            agrees
        });
        Self {
            message,
            prose,
            ask: None,
            uncut: None,
        }
    }

    /// The sentence `build` makes, which may format a failed command's error,
    /// with the same sentence carrying that command's whole output kept for
    /// the operation record. `build` runs twice.
    pub fn keeping_output(build: impl Fn() -> Self) -> Self {
        let shown = build();
        let whole = crate::command_output::with_whole_output(&build);
        let whole = match whole.uncut {
            Some(uncut) => *uncut,
            None => whole.as_prose(),
        };
        shown.with_uncut(whole)
    }

    /// An engine error's sentence, with its names as chips when it carries them.
    pub fn from_error(error: &anyhow::Error) -> Self {
        Self::keeping_output(|| {
            Self::from_parts(error.to_string(), crate::answer::reason_of(error).segments)
        })
    }

    /// [`Self::from_error`] for the whole chain, as `{error:#}` prints it: the
    /// outer layer keeps its names as chips and its causes follow as words.
    pub fn from_error_chain(error: &anyhow::Error) -> Self {
        Self::keeping_output(|| Self::chain_of(error))
    }

    fn chain_of(error: &anyhow::Error) -> Self {
        let outer = error.to_string();
        let full = format!("{error:#}");
        let prose = crate::answer::reason_of(error)
            .segments
            .map(Prose::from_segments)
            .filter(|prose| prose.plain() == outer);
        match (prose, full.strip_prefix(&outer)) {
            (Some(prose), Some(causes)) => Self::from(prose.text(causes)),
            _ => Self::plain(full),
        }
    }

    /// This sentence, marked as a question to put to the user.
    #[must_use]
    pub fn with_ask(mut self, ask: StatusAsk) -> Self {
        self.ask = Some(ask);
        self
    }

    /// This sentence as shown, with `uncut` as the same sentence carrying the
    /// command output it cut whole; kept only when the two differ.
    #[must_use]
    pub fn with_uncut(mut self, uncut: Prose) -> Self {
        self.uncut = (uncut.plain() != self.message).then(|| Box::new(uncut));
        self
    }

    /// The sentence with every command output it cut kept whole, when it cut one.
    pub fn uncut(&self) -> Option<&Prose> {
        self.uncut.as_deref()
    }

    /// This sentence as prose, its plain spelling as words when it has no parts.
    fn as_prose(&self) -> Prose {
        self.prose
            .clone()
            .unwrap_or_else(|| Prose::new().text(&self.message))
    }

    /// The question this sentence puts, if it is one.
    pub fn ask(&self) -> Option<&StatusAsk> {
        self.ask.as_ref()
    }

    /// The plain spelling: what the terminal UI prints, word for word.
    pub fn message(&self) -> &str {
        &self.message
    }

    /// The prose, or `None` when the sentence carries no structure.
    pub fn prose(&self) -> Option<&Prose> {
        self.prose.as_ref()
    }

    /// The parts, or `None` when the sentence carries no structure.
    pub fn segments(&self) -> Option<&[ProseSegment]> {
        self.prose.as_ref().map(Prose::segments)
    }

    /// Split into the plain spelling and the parts.
    pub fn into_parts(self) -> (String, Option<Vec<ProseSegment>>) {
        (self.message, self.prose.map(Prose::into_segments))
    }

    /// Whether the message is empty.
    pub fn is_empty(&self) -> bool {
        self.message.is_empty()
    }

    /// Append another sentence: words, or a whole sentence built elsewhere,
    /// whose names come along.
    pub fn push(&mut self, part: impl Into<StatusText>) {
        let part = part.into();
        if part.message.is_empty() {
            return;
        }
        if self.uncut.is_some() || part.uncut.is_some() {
            let own = self
                .uncut
                .take()
                .map_or_else(|| self.as_prose(), |own| *own);
            let added = part
                .uncut
                .as_deref()
                .cloned()
                .unwrap_or_else(|| part.as_prose());
            self.uncut = Some(Box::new(own.then(added)));
        }
        let own = self
            .prose
            .take()
            .unwrap_or_else(|| Prose::new().text(&self.message));
        let joined = match part.prose {
            Some(prose) => own.then(prose),
            None => own.text(&part.message),
        };
        self.message.push_str(&part.message);
        self.prose = Some(joined);
    }

    /// Append a name the plain spelling wraps in straight double quotes.
    pub fn push_quoted(&mut self, name: impl fmt::Display) {
        self.push(Prose::new().quoted(name.to_string()));
    }

    /// Append a name the plain spelling leaves bare (a path, a URL, a number).
    pub fn push_name(&mut self, name: impl fmt::Display) {
        self.push(Prose::new().name(name.to_string()));
    }

    /// Append `a`, `a and b`, or `a, b and c`, each as an unquoted name chip.
    pub fn push_names(&mut self, names: &[&str]) {
        let mut prose = Prose::new();
        prose.push_names(names);
        self.push(prose);
    }
}

#[cfg(test)]
impl StatusText {
    /// The names the sentence carries as chips, in reading order; empty for a
    /// sentence that arrived as a finished string.
    pub(crate) fn chip_names(&self) -> Vec<&str> {
        self.segments()
            .unwrap_or_default()
            .iter()
            .filter_map(|segment| match segment {
                ProseSegment::Name { name, .. } => Some(name.as_str()),
                ProseSegment::Text(_) => None,
            })
            .collect()
    }
}

/// Build a [`StatusText`] from its parts, in reading order.
///
/// ```
/// use dux_core::status_text;
/// let text = status_text!["Checked out ", q("main"), " in ", n("/src/app"), "."];
/// assert_eq!(text, "Checked out \"main\" in /src/app.");
/// ```
///
/// - `q(expr)`: a name the plain spelling wraps in straight double quotes;
/// - `n(expr)`: a name the plain spelling leaves bare;
/// - anything else: words, or a whole [`StatusText`] or [`Prose`] spliced in.
#[macro_export]
macro_rules! status_text {
    () => {
        $crate::status_text::StatusText::new()
    };
    ($($part:tt)+) => {{
        let mut __status_text = $crate::status_text::StatusText::new();
        $crate::__status_text_parts!(__status_text; $($part)*);
        __status_text
    }};
}

#[doc(hidden)]
#[macro_export]
macro_rules! __status_text_parts {
    ($t:ident;) => {};
    ($t:ident; q($e:expr) $(, $($rest:tt)*)?) => {
        $t.push_quoted(&$e);
        $crate::__status_text_parts!($t; $($($rest)*)?);
    };
    ($t:ident; n($e:expr) $(, $($rest:tt)*)?) => {
        $t.push_name(&$e);
        $crate::__status_text_parts!($t; $($($rest)*)?);
    };
    ($t:ident; $e:expr $(, $($rest:tt)*)?) => {
        $t.push($e);
        $crate::__status_text_parts!($t; $($($rest)*)?);
    };
}

impl From<Prose> for StatusText {
    fn from(prose: Prose) -> Self {
        Self {
            message: prose.plain(),
            prose: Some(prose),
            ask: None,
            uncut: None,
        }
    }
}

impl From<String> for StatusText {
    fn from(message: String) -> Self {
        Self::plain(message)
    }
}

impl From<&str> for StatusText {
    fn from(message: &str) -> Self {
        Self::plain(message)
    }
}

impl From<&String> for StatusText {
    fn from(message: &String) -> Self {
        Self::plain(message.as_str())
    }
}

impl From<Cow<'_, str>> for StatusText {
    fn from(message: Cow<'_, str>) -> Self {
        Self::plain(message.into_owned())
    }
}

impl From<&StatusText> for StatusText {
    fn from(text: &StatusText) -> Self {
        text.clone()
    }
}

/// A sentence reads as its plain spelling wherever it is only looked at, so a
/// producer that builds one from parts changes nothing for such a reader.
impl std::ops::Deref for StatusText {
    type Target = str;

    fn deref(&self) -> &str {
        &self.message
    }
}

impl fmt::Display for StatusText {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.message)
    }
}

impl PartialEq<str> for StatusText {
    fn eq(&self, other: &str) -> bool {
        self.message == other
    }
}

impl PartialEq<&str> for StatusText {
    fn eq(&self, other: &&str) -> bool {
        self.message == *other
    }
}

impl PartialEq<String> for StatusText {
    fn eq(&self, other: &String) -> bool {
        &self.message == other
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_error_reads_as_a_sentence_with_its_names_as_chips() {
        let refusal = anyhow::Error::new(crate::answer::Refused::prose(
            Prose::new().text("failed to open ").quoted("main"),
        ));
        let sentence = StatusText::from_error(&refusal);
        assert_eq!(sentence.message(), "failed to open \"main\"");
        assert_eq!(sentence.chip_names(), ["main"]);

        let caused = refusal.context("outer words");
        let chain = StatusText::from_error_chain(&caused);
        assert_eq!(chain.message(), "outer words: failed to open \"main\"");
        assert!(
            chain.chip_names().is_empty(),
            "a plain outer layer has no names: {chain:?}"
        );

        let under = anyhow::Error::new(std::io::Error::other("no such file")).context(
            crate::answer::Refused::prose(Prose::new().text("failed to open ").quoted("main")),
        );
        let chain = StatusText::from_error_chain(&under);
        assert_eq!(chain.message(), "failed to open \"main\": no such file");
        assert_eq!(chain.chip_names(), ["main"]);
    }

    /// The plain message the terminal UI prints and the parts the web chips
    /// come from the same names, so both lose the bidi controls together.
    #[test]
    fn a_status_name_is_stripped_in_the_message_and_the_parts_alike() {
        let status = crate::status_text!["Deleted ", q("feat\u{202E}xe"), " in ", n("/r\u{200F}")];
        assert_eq!(status.message(), "Deleted \"featxe\" in /r");
        assert_eq!(
            status.segments().expect("built from parts"),
            &[text("Deleted "), quoted("featxe"), text(" in "), bare("/r")]
        );
    }

    fn text(s: &str) -> ProseSegment {
        ProseSegment::Text(s.to_string())
    }

    fn bare(s: &str) -> ProseSegment {
        ProseSegment::Name {
            name: s.to_string(),
            quoted: false,
        }
    }

    fn quoted(s: &str) -> ProseSegment {
        ProseSegment::Name {
            name: s.to_string(),
            quoted: true,
        }
    }

    #[test]
    fn a_quoted_name_keeps_its_quotes_in_the_plain_spelling_and_drops_them_in_the_segment() {
        let built = crate::status_text![
            "Checked out ",
            q("main"),
            " for project ",
            q("p1-name"),
            "."
        ];
        assert_eq!(
            built.message(),
            "Checked out \"main\" for project \"p1-name\"."
        );
        assert_eq!(
            built.segments().unwrap(),
            &[
                text("Checked out "),
                quoted("main"),
                text(" for project "),
                quoted("p1-name"),
                text("."),
            ]
        );
    }

    #[test]
    fn a_bare_name_stays_bare_in_the_plain_spelling() {
        let built = crate::status_text!["Saved to ", n("/tmp/a b/c.txt"), "."];
        assert_eq!(built.message(), "Saved to /tmp/a b/c.txt.");
        assert_eq!(
            built.segments().unwrap(),
            &[text("Saved to "), bare("/tmp/a b/c.txt"), text(".")]
        );
    }

    #[test]
    fn a_leading_name_has_no_empty_text_before_it() {
        let built = crate::status_text![q("feature"), " is gone."];
        assert_eq!(
            built.segments().unwrap(),
            &[quoted("feature"), text(" is gone.")]
        );
    }

    #[test]
    fn a_plain_string_carries_no_segments() {
        let plain: StatusText = format!("Nothing to name {}.", 3).into();
        assert_eq!(plain.message(), "Nothing to name 3.");
        assert_eq!(plain.segments(), None);
    }

    #[test]
    fn splicing_a_structured_sentence_keeps_its_names_and_merges_adjacent_words() {
        let suffix = crate::status_text![" New worktrees branch from ", q("main"), " now."];
        let built = crate::status_text!["Checked out ", q("main"), ".", suffix];
        assert_eq!(
            built.message(),
            "Checked out \"main\". New worktrees branch from \"main\" now."
        );
        assert_eq!(
            built.segments().unwrap(),
            &[
                text("Checked out "),
                quoted("main"),
                text(". New worktrees branch from "),
                quoted("main"),
                text(" now."),
            ]
        );
    }

    #[test]
    fn splicing_an_empty_sentence_changes_nothing() {
        let built = crate::status_text!["Done", String::new(), "."];
        assert_eq!(built.segments().unwrap(), &[text("Done.")]);
    }

    #[test]
    fn a_plain_sentence_gains_structure_when_a_name_is_pushed_onto_it() {
        let mut built = StatusText::plain("Removed ");
        built.push_quoted("dev");
        assert_eq!(built.message(), "Removed \"dev\"");
        assert_eq!(
            built.segments().unwrap(),
            &[text("Removed "), quoted("dev")]
        );
    }

    #[test]
    fn a_dialog_prose_spliced_in_keeps_its_names() {
        let prose = Prose::new().text("agent ").quoted("feat");
        let built = crate::status_text!["Stopped ", prose, "."];
        assert_eq!(built.message(), "Stopped agent \"feat\".");
        assert_eq!(
            built.segments().unwrap(),
            &[text("Stopped agent "), quoted("feat"), text(".")]
        );
    }

    #[test]
    fn names_with_multibyte_characters_are_carried_whole() {
        let built = crate::status_text!["Añadido ", q("rama-ñ✓"), " ✓"];
        assert_eq!(built.message(), "Añadido \"rama-ñ✓\" ✓");
        assert_eq!(
            built.segments().unwrap(),
            &[text("Añadido "), quoted("rama-ñ✓"), text(" ✓")]
        );
    }

    #[test]
    fn segments_serialize_as_the_browsers_prose_shape() {
        let built = crate::status_text!["Pushed ", q("main"), " to ", n("origin"), "."];
        let json = serde_json::to_value(built.segments().unwrap()).unwrap();
        assert_eq!(
            json,
            serde_json::json!([
                "Pushed ",
                {"name": "main", "quoted": true},
                " to ",
                {"name": "origin", "quoted": false},
                "."
            ])
        );
        assert_eq!(json, built.prose().unwrap().to_json(), "one JSON shape");
    }

    #[test]
    fn parts_that_do_not_spell_the_message_are_dropped_on_reassembly() {
        let built = crate::status_text!["On ", q("main"), "."];
        let (message, segments) = built.clone().into_parts();
        assert_eq!(StatusText::from_parts(message, segments.clone()), built);
        let (other, logged) = crate::logger::capture_for_test(|| {
            StatusText::from_parts("Something else.".into(), segments)
        });
        assert_eq!(other.segments(), None);
        assert_eq!(other.message(), "Something else.");
        // A disagreement means a producer upstream is wrong; the fallback hides
        // it from the user, so the log is where it can still be found.
        assert!(
            logged
                .iter()
                .any(|line| line.starts_with("DEBUG") && line.contains("Something else.")),
            "{logged:?}"
        );
    }

    #[test]
    fn it_compares_equal_to_its_plain_spelling() {
        let built = crate::status_text!["Opened ", n(42), "."];
        assert_eq!(built, "Opened 42.");
        assert_eq!(built, "Opened 42.".to_string());
        assert_eq!(built.to_string(), "Opened 42.");
        assert_eq!(built.message(), "Opened 42.");
    }
}
