//! The agent CLIs whose command lines dux builds, and the variables a launch
//! must not inherit from the dux that starts it. A CLI is known by its own
//! answer to `--version` (see [`recognise`]); any other command runs as configured.

pub mod agy;
pub mod claude;
#[cfg(test)]
mod cli_answers_tests;
pub mod codex;
#[cfg(test)]
mod codex_launch_tests;
pub mod copilot;
pub mod grok;
pub mod helper;
pub mod launcher;
pub mod opencode;
mod plugin_folder;
pub mod recognise;
pub mod report;

use std::fmt;

/// A CLI dux knows and builds command lines for.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum KnownCli {
    /// Claude Code.
    Claude,
    /// `OpenAI` Codex.
    Codex,
    /// `OpenCode`.
    OpenCode,
    /// GitHub Copilot CLI.
    Copilot,
    /// Grok Build.
    Grok,
    /// Google Antigravity CLI, `agy`.
    Agy,
}

impl KnownCli {
    /// Every known CLI, in the order the docs list them.
    pub const ALL: [Self; 6] = [
        Self::Claude,
        Self::Codex,
        Self::OpenCode,
        Self::Copilot,
        Self::Grok,
        Self::Agy,
    ];

    /// The name a `cli` setting uses for this CLI, which is also its command's
    /// usual file name.
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Claude => "claude",
            Self::Codex => "codex",
            Self::OpenCode => "opencode",
            Self::Copilot => "copilot",
            Self::Grok => "grok",
            Self::Agy => "agy",
        }
    }

    /// The CLI a `cli` setting names, matched exactly.
    pub fn parse(name: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|cli| cli.as_str() == name)
    }

    /// The CLI's own name, for a sentence.
    pub const fn display_name(self) -> &'static str {
        match self {
            Self::Claude => "Claude",
            Self::Codex => "Codex",
            Self::OpenCode => "OpenCode",
            Self::Copilot => "Copilot",
            Self::Grok => "Grok",
            Self::Agy => "Antigravity",
        }
    }

    /// The oldest version whose conversations dux tracks: the version each CLI's
    /// behaviour was tried on. An older one runs as an untracked command.
    pub fn first_tracked_version(self) -> Version {
        let parts: &[u32] = match self {
            Self::Claude => &[2, 1, 348],
            Self::Codex => &[0, 177, 4],
            Self::OpenCode => &[2, 4, 4],
            Self::Copilot => &[1, 0, 127],
            Self::Grok => &[2, 0, 21],
            Self::Agy => &[1, 5, 31],
        };
        Version(parts.to_vec())
    }

    /// The command-line options that keep this CLI from updating itself.
    /// The CLIs whose switch is a variable return none; see [`UPDATE_SWITCH_VARIABLES`].
    pub(crate) const fn update_switch_args(self) -> &'static [&'static str] {
        match self {
            Self::Codex => &["-c", codex::NO_UPDATE_CHECK],
            Self::Copilot => &[copilot::NO_UPDATE],
            Self::Claude | Self::OpenCode | Self::Grok | Self::Agy => &[],
        }
    }
}

impl fmt::Display for KnownCli {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

/// The variables that keep Claude, `OpenCode`, Grok and agy from updating
/// themselves. Each is read by one CLI only, so a check sets them all.
pub(crate) const UPDATE_SWITCH_VARIABLES: &[(&str, &str)] = &[
    claude::NO_UPDATE,
    opencode::NO_UPDATE,
    grok::NO_UPDATE,
    agy::NO_UPDATE,
];

/// A version number as a CLI prints it: dot-separated numbers, compared part
/// by part, a missing part counting as 0.
#[derive(Clone, Debug)]
pub struct Version(Vec<u32>);

impl Version {
    /// A version from one word of a CLI's answer (`2.1.348`, `v2.4.4`, `1.0.127.`),
    /// ignoring a suffix after `-` or `+`; `None` below two numeric parts.
    pub fn parse(word: &str) -> Option<Self> {
        let word = word.strip_prefix('v').unwrap_or(word);
        let word = word.strip_suffix('.').unwrap_or(word);
        let core = word.split(['-', '+']).next().unwrap_or(word);
        let parts = core
            .split('.')
            .map(|part| {
                if part.is_empty() || !part.bytes().all(|b| b.is_ascii_digit()) {
                    return None;
                }
                part.parse::<u32>().ok()
            })
            .collect::<Option<Vec<u32>>>()?;
        (parts.len() >= 2).then_some(Self(parts))
    }

    fn part(&self, index: usize) -> u32 {
        self.0.get(index).copied().unwrap_or(0)
    }
}

impl Ord for Version {
    fn cmp(&self, other: &Self) -> std::cmp::Ordering {
        let len = self.0.len().max(other.0.len());
        (0..len)
            .map(|i| self.part(i).cmp(&other.part(i)))
            .find(|ordering| ordering.is_ne())
            .unwrap_or(std::cmp::Ordering::Equal)
    }
}

impl PartialEq for Version {
    fn eq(&self, other: &Self) -> bool {
        self.cmp(other).is_eq()
    }
}

impl Eq for Version {}

impl std::hash::Hash for Version {
    fn hash<H: std::hash::Hasher>(&self, state: &mut H) {
        let significant = self
            .0
            .iter()
            .rposition(|part| *part != 0)
            .map_or(0, |i| i + 1);
        self.0[..significant].hash(state);
    }
}

impl PartialOrd for Version {
    fn partial_cmp(&self, other: &Self) -> Option<std::cmp::Ordering> {
        Some(self.cmp(other))
    }
}

impl fmt::Display for Version {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let mut first = true;
        for part in &self.0 {
            if !first {
                f.write_str(".")?;
            }
            write!(f, "{part}")?;
            first = false;
        }
        Ok(())
    }
}

/// Which known CLI a provider's command is, and its version.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct CliIdentity {
    /// The CLI.
    pub cli: KnownCli,
    /// The version it reported.
    pub version: Version,
}

impl CliIdentity {
    /// Whether this version is new enough for dux to track its conversations.
    pub fn is_tracked_version(&self) -> bool {
        self.version >= self.cli.first_tracked_version()
    }
}

/// Variables a CLI sets to mark the programs it starts as inside one of its
/// conversations; a CLI started in a tab would take the outer one for its own.
const INHERITED_MARKS: &[&str] = &[
    "OSC7577_TOKEN",
    "CLAUDECODE",
    "CLAUDE_CODE_CHILD_SESSION",
    "CLAUDE_CODE_SESSION_ID",
    "CLAUDE_CODE_MESSAGING_TOKEN",
    "CODEX_THREAD_ID",
    "GROK_SESSION_ID",
    "ANTIGRAVITY_CONVERSATION_ID",
    "COPILOT_AGENT_SESSION_ID",
    "OMPCODE",
];

/// The beginning of the variables an outer dux gives a launch to report its
/// conversation with.
const INHERITED_MARK_PREFIX: &str = "DUX_REPORT_";

/// The variables a launch must not inherit: each listed mark and each `inherited` outer-dux
/// report variable. Removed before the person's `[env]` applies, so a mark set there stays.
pub(crate) fn marks_to_remove<'a>(inherited: impl IntoIterator<Item = &'a str>) -> Vec<String> {
    INHERITED_MARKS
        .iter()
        .copied()
        .chain(
            inherited
                .into_iter()
                .filter(|name| name.starts_with(INHERITED_MARK_PREFIX)),
        )
        .map(str::to_string)
        .collect()
}

/// Stand-in programs for tests that write a script and run it at once.
#[cfg(any(test, feature = "test-support"))]
pub mod test_scripts {
    use std::io::Write as _;
    use std::os::unix::fs::PermissionsExt as _;
    use std::path::Path;
    use std::time::{Duration, Instant};

    /// The first argument a stand-in answers with a quiet exit, before its body.
    const WARMUP_ARG: &str = "--dux-test-warmup";

    /// Write `body` as the shell script at `path`, executable and ready to run.
    ///
    /// A child another test thread forks keeps the file's write handle until it
    /// execs, so exec fails with "text file busy"; running the script once on the
    /// warm-up argument waits that out.
    ///
    /// # Panics
    ///
    /// Panics when the script cannot be written or made executable, or stays busy for ten seconds.
    pub fn write(path: &Path, body: &str) {
        let script = format!("#!/bin/sh\ncase \"$1\" in {WARMUP_ARG}) exit 0 ;; esac\n{body}");
        let mut file = std::fs::File::create(path).expect("create the stand-in");
        file.write_all(script.as_bytes())
            .expect("write the stand-in");
        drop(file);
        std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o755))
            .expect("make the stand-in executable");
        wait_until_runnable(path);
    }

    /// Run `path` with the warm-up argument until it is not busy: a program dux
    /// itself wrote, which must exit quietly on an argument it does not know.
    ///
    /// # Panics
    ///
    /// Panics when the program stays busy for ten seconds or cannot be run.
    pub fn wait_until_runnable(path: &Path) {
        let deadline = Instant::now() + Duration::from_secs(10);
        loop {
            match warm_up(path).status() {
                Ok(_) => return,
                Err(error) if error.raw_os_error() == Some(26) && Instant::now() < deadline => {
                    std::thread::sleep(Duration::from_millis(5));
                }
                Err(error) => panic!("the stand-in {} is not runnable: {error}", path.display()),
            }
        }
    }

    /// The warm-up run of `path`, without the report variables of a dux the
    /// tests may run inside: dux's launcher would hand the warm-up to that dux.
    fn warm_up(path: &Path) -> std::process::Command {
        let mut command = std::process::Command::new(path);
        command.arg(WARMUP_ARG).env_remove("DUX_REPORT_BIN");
        for (name, _) in std::env::vars_os() {
            if name
                .to_str()
                .is_some_and(|name| name.starts_with(super::INHERITED_MARK_PREFIX))
            {
                command.env_remove(name);
            }
        }
        command
    }

    #[cfg(test)]
    mod tests {
        use super::*;
        // macOS runs a file that is open for writing, so only Linux has a
        // busy script to wait for.
        #[cfg(target_os = "linux")]
        #[test]
        fn a_script_still_open_for_writing_is_waited_for() {
            let dir = tempfile::tempdir().expect("tempdir");
            let path = dir.path().join("stand-in");
            std::fs::write(&path, "#!/bin/sh\nexit 0\n").expect("write");
            std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o755)).expect("chmod");
            let open = std::fs::OpenOptions::new()
                .append(true)
                .open(&path)
                .expect("open for writing");
            let busy = std::process::Command::new(&path).status();
            assert_eq!(
                busy.expect_err("busy while open").raw_os_error(),
                Some(26),
                "the precondition: a file open for writing cannot be run"
            );
            let closer = std::thread::spawn(move || {
                std::thread::sleep(Duration::from_millis(100));
                drop(open);
            });
            wait_until_runnable(&path);
            closer.join().expect("closer");
        }

        /// A test run inside a dux tab inherits that dux's launch variables;
        /// the warm-up of dux's launcher must not reach that dux.
        #[test]
        fn the_warm_up_runs_without_the_report_variables_of_a_dux_around_it() {
            let removed: Vec<_> = warm_up(Path::new("stand-in"))
                .get_envs()
                .filter(|(_, value)| value.is_none())
                .map(|(name, _)| name.to_owned())
                .collect();
            assert!(
                removed.iter().any(|name| name == "DUX_REPORT_BIN"),
                "{removed:?}"
            );
        }

        #[test]
        fn a_written_script_runs_and_answers_the_warm_up_without_its_body() {
            let dir = tempfile::tempdir().expect("tempdir");
            let path = dir.path().join("stand-in");
            write(&path, "echo body\n");
            let output = std::process::Command::new(&path).output().expect("run");
            assert_eq!(String::from_utf8_lossy(&output.stdout), "body\n");
            let warm = std::process::Command::new(&path)
                .arg(WARMUP_ARG)
                .output()
                .expect("run");
            assert_eq!(warm.stdout, b"");
        }
    }
}

/// The id of one conversation of a CLI: 1 to [`Self::MAX_CHARS`] characters from
/// `A-Z a-z 0-9 _ -`, not starting with `-`, so it never reads as an option. Anything
/// else is refused before it is stored or put on a command line.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct ConversationId(String);

impl ConversationId {
    /// The longest id dux accepts, in characters.
    pub const MAX_CHARS: usize = 128;

    /// `text` as an id, or `None` when it breaks the rule above.
    pub fn parse(text: &str) -> Option<Self> {
        let valid = !text.is_empty()
            && text.len() <= Self::MAX_CHARS
            && !text.starts_with('-')
            && text
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b'-');
        valid.then(|| Self(text.to_string()))
    }

    /// A new random id in the UUID form the CLIs that take a chosen id accept.
    pub(crate) fn new_uuid() -> Self {
        Self(uuid::Uuid::new_v4().to_string())
    }

    /// The id as text.
    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl fmt::Display for ConversationId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

/// How one launch of a tab starts its conversation: the answer of
/// `Engine::tab_resume_decision`, the one place that decides.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum TabStart {
    /// The provider's conversations are not tracked: its `args`, plus its
    /// `resume_args` when this says resume.
    AsToday(crate::model::ConversationStart),
    /// A new conversation, under this id when the CLI takes a chosen one.
    New(Option<ConversationId>),
    /// The conversation the tab's record names.
    Reopen(ConversationId),
    /// The CLI's own "continue" once, for a conversation from before dux kept ids.
    ContinueOnce,
    /// Nothing starts, for the reason given.
    Blocked(Blocked),
}

impl TabStart {
    /// Whether the launch picks a conversation back up rather than starting one.
    pub fn is_resume(&self) -> bool {
        match self {
            Self::AsToday(start) => start.is_resume(),
            Self::Reopen(_) | Self::ContinueOnce => true,
            Self::New(_) | Self::Blocked(_) => false,
        }
    }

    /// Whether the launch follows the tab's own conversation record.
    pub fn is_tracked(&self) -> bool {
        match self {
            Self::AsToday(_) => false,
            Self::New(_) | Self::Reopen(_) | Self::ContinueOnce | Self::Blocked(_) => true,
        }
    }

    /// The conversation start a surface words: resume or fresh.
    pub fn conversation_start(&self) -> crate::model::ConversationStart {
        if self.is_resume() {
            crate::model::ConversationStart::Resume
        } else {
            crate::model::ConversationStart::Fresh
        }
    }
}

/// Why a tab's launch starts nothing.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Blocked {
    /// What is in the way.
    pub reason: BlockReason,
    /// The agent of the tab in the way.
    pub session_id: String,
    /// The tab in the way.
    pub tab_id: String,
    /// That agent's name.
    pub agent_label: String,
}

/// What keeps a tab's launch from starting.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum BlockReason {
    /// Another tab runs this conversation, or is starting it.
    OpenInAnotherTab,
    /// The CLI's "continue" would pick the conversation another tab in the same
    /// folder has.
    FolderHasAnother,
}

impl Blocked {
    /// The sentence the card and the status give.
    pub fn sentence(&self) -> crate::prose::Prose {
        match self.reason {
            BlockReason::OpenInAnotherTab => crate::prose::Prose::new()
                .text("This conversation is open in a tab of ")
                .name(&self.agent_label)
                .text(". Close it there first, or start a new conversation here."),
            BlockReason::FolderHasAnother => crate::prose::Prose::new()
                .text("Continuing here would pick the conversation a tab of ")
                .name(&self.agent_label)
                .text(" has in this folder. Start a new conversation here instead."),
        }
    }
}

/// How dux words a reopen that found nothing, chosen by what the CLI said.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum MissingWording {
    /// The CLI says the conversation does not exist.
    Gone,
    /// The CLI says the conversation is open somewhere else.
    OpenElsewhere,
    /// Anything else.
    DidNotOpen,
}

impl MissingWording {
    /// The stable wire spelling.
    pub fn wire(self) -> &'static str {
        match self {
            Self::Gone => "gone",
            Self::OpenElsewhere => "open_elsewhere",
            Self::DidNotOpen => "did_not_open",
        }
    }
}

/// Where a report about a tab's conversation came from: the CLI's own feature
/// wins over what dux reads off its output.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum ReportOrigin {
    /// An id option, a hook, a plugin or a report the CLI makes.
    Feature,
    /// Text such as a title.
    Output,
}

/// What a report says is on screen.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ReportEvent {
    /// This conversation; `used` when it holds a message.
    Showing {
        /// The conversation.
        id: ConversationId,
        /// Whether it holds a message, as far as the report says.
        used: bool,
    },
    /// No conversation. It changes nothing.
    NothingOpen,
}

/// One report about a tab's conversation, already read and its signature checked.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Report {
    /// Where it came from.
    pub origin: ReportOrigin,
    /// When it was made, in milliseconds since the Unix epoch.
    pub time_ms: u64,
    /// The process that made it, where the report names one.
    pub pid: Option<u32>,
    /// What it says.
    pub event: ReportEvent,
}

/// A report as the tab's terminal carried it, with its sender's process session
/// read on arrival: a CLI that exits after its last report is gone when dux judges it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct ArrivedReport {
    /// The bytes after `7577;`, or the text of a signed line, not yet checked.
    pub payload: Vec<u8>,
    /// The process the report names and its process session as it was then;
    /// `None` when the report names none.
    pub sender: Option<(u32, Option<u32>)>,
}

impl ArrivedReport {
    /// `payload` as it arrives now, with the session of the process it names;
    /// `leader` is the terminal's child while it is not reaped.
    pub(crate) fn now(payload: Vec<u8>, leader: Option<u32>) -> Self {
        Self::placed(payload, leader, &process_session_of)
    }

    /// [`Self::now`] with `session_of` answering a process's session.
    fn placed(
        payload: Vec<u8>,
        leader: Option<u32>,
        session_of: &dyn Fn(u32) -> Option<u32>,
    ) -> Self {
        // macOS gives no session for an exited process even before the reap;
        // until the reap the pid is still the child's, and it leads session `pid`.
        let sender = reporting_pid(&payload).map(|pid| {
            let session = session_of(pid).or_else(|| (leader == Some(pid)).then_some(pid));
            (pid, session)
        });
        Self { payload, sender }
    }
}

/// The process a report names: the `pid=` field of an `OSC 7577` body, or the
/// pid of a signed line.
fn reporting_pid(payload: &[u8]) -> Option<u32> {
    if payload.starts_with(report::SIGNED_LINE_PREFIX.as_bytes()) {
        return report::signed_line_pid(payload);
    }
    let text = std::str::from_utf8(payload).ok()?;
    text.split(':')
        .find_map(|field| field.strip_prefix("pid="))
        .and_then(|pid| pid.parse().ok())
}

/// The process session of process `pid`, `None` when it is gone.
pub(crate) fn process_session_of(pid: u32) -> Option<u32> {
    rustix::process::Pid::from_raw(i32::try_from(pid).ok()?)
        .and_then(|pid| rustix::process::getsid(Some(pid)).ok())
        .map(|sid| sid.as_raw_pid().unsigned_abs())
}

/// A launch's secret: 32 random letters and digits.
pub(crate) fn new_secret() -> String {
    const ALPHABET: &[u8] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789";
    let mut raw = [0u8; 32];
    // A secret others could guess would let them move a tab's record, and nothing
    // else gives randomness when the system does not.
    getrandom::fill(&mut raw)
        .expect("Linux and macOS always give randomness to a process that asks");
    raw.iter()
        .map(|byte| char::from(ALPHABET[usize::from(*byte) % ALPHABET.len()]))
        .collect()
}

/// Now, in milliseconds since the Unix epoch.
pub(crate) fn now_ms() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .ok()
        .and_then(|elapsed| u64::try_from(elapsed.as_millis()).ok())
        .unwrap_or(0)
}

/// Whether a run's last lines hold `sentence`, read joined and without spaces so a
/// wrapped sentence counts.
fn excerpt_says(excerpt: &[String], sentence: &str) -> bool {
    let squeezed = |text: &str| text.split_whitespace().collect::<String>();
    squeezed(&excerpt.concat()).contains(&squeezed(sentence))
}

/// What one of the person's arguments does that turns tracking off.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum UntrackingEffect {
    /// It chooses the conversation the CLI opens.
    ChoosesConversation,
    /// It runs the CLI without a screen.
    RunsWithoutScreen,
    /// It is an opening prompt, after which the CLI takes no reopen of its own.
    OpensWithPrompt,
    /// It names a settings file, which dux leaves as it is, so the CLI gets
    /// none of dux's settings.
    NamesSettingsFile,
    /// It gives settings text that is not a JSON object, which dux cannot add
    /// its own settings to.
    SettingsNotJson,
}

/// One of the person's arguments that turns tracking off, and what it does.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct UntrackingArg {
    /// The argument as written.
    pub(crate) arg: String,
    /// What it does.
    pub(crate) effect: UntrackingEffect,
}

/// Names of arguments, long ones with their `--` and one-letter ones.
pub(crate) struct ArgNames {
    pub(crate) long: &'static [&'static str],
    pub(crate) short: &'static [char],
}

/// The first of `args` named in `chooses` or in `no_screen`, with what it does.
pub(crate) fn first_untracking_arg(
    args: &[String],
    chooses: &ArgNames,
    no_screen: &ArgNames,
) -> Option<UntrackingArg> {
    args.iter().find_map(|arg| {
        let one = std::slice::from_ref(arg);
        [
            (chooses, UntrackingEffect::ChoosesConversation),
            (no_screen, UntrackingEffect::RunsWithoutScreen),
        ]
        .into_iter()
        .find_map(|(names, effect)| {
            first_listed_arg(one, names.long, names.short).map(|arg| UntrackingArg { arg, effect })
        })
    })
}

/// [`first_untracking_arg`], else the first word of `args` that is neither an
/// option nor the value of one of `options_with_value`, when it is one of
/// `subcommands`: a command that runs without a screen.
fn first_untracking_arg_or_subcommand(
    args: &[String],
    chooses: &ArgNames,
    no_screen: &ArgNames,
    options_with_value: &[&str],
    subcommands: &[&str],
) -> Option<UntrackingArg> {
    first_untracking_arg(args, chooses, no_screen).or_else(|| {
        let mut takes_value = false;
        args.iter()
            .find(|arg| {
                if std::mem::take(&mut takes_value) {
                    return false;
                }
                if arg.starts_with('-') {
                    takes_value = options_with_value.contains(&arg.as_str());
                    return false;
                }
                true
            })
            .filter(|word| subcommands.contains(&word.as_str()))
            .map(|word| UntrackingArg {
                arg: word.clone(),
                effect: UntrackingEffect::RunsWithoutScreen,
            })
    })
}

/// The text of the variable `name` in a launch's `environment`; none when it is
/// unset or not text.
fn environment_text(
    environment: &[(std::ffi::OsString, std::ffi::OsString)],
    name: &str,
) -> Option<String> {
    environment
        .iter()
        .find(|(set, _)| set == name)
        .and_then(|(_, value)| value.to_str())
        .map(str::to_string)
}

/// The first of `args` named by `long` (`--flag`, `--flag=value`) or `short`
/// (`-f`, alone or joined with other one-letter flags).
pub(crate) fn first_listed_arg(args: &[String], long: &[&str], short: &[char]) -> Option<String> {
    args.iter().find_map(|arg| {
        if let Some(name) = arg.strip_prefix("--") {
            let name = name.split_once('=').map_or(name, |(name, _)| name);
            return long
                .iter()
                .any(|listed| listed.strip_prefix("--") == Some(name))
                .then(|| arg.clone());
        }
        let letters = arg.strip_prefix('-')?;
        letters
            .chars()
            .take_while(char::is_ascii_alphabetic)
            .any(|letter| short.contains(&letter))
            .then(|| arg.clone())
    })
}

impl KnownCli {
    /// Whether an agent that ran this CLI before dux kept ids continues its
    /// earlier conversation once.
    pub(crate) fn continues_from_before(self) -> bool {
        #[cfg(test)]
        if self == Self::Copilot && test_hooks::COPILOT_CONTINUES.get() {
            return true;
        }
        match self {
            Self::Claude => claude::CONTINUES_FROM_BEFORE,
            Self::Codex => codex::CONTINUES_FROM_BEFORE,
            Self::OpenCode => opencode::CONTINUES_FROM_BEFORE,
            Self::Copilot => copilot::CONTINUES_FROM_BEFORE,
            Self::Grok => grok::CONTINUES_FROM_BEFORE,
            Self::Agy => agy::CONTINUES_FROM_BEFORE,
        }
    }

    /// What a person types inside the CLI to pick one of its own earlier
    /// conversations, for a CLI whose agents from before start new.
    pub(crate) const fn earlier_conversations_command(self) -> Option<&'static str> {
        match self {
            Self::Copilot => Some("/resume"),
            Self::Claude | Self::Codex | Self::OpenCode | Self::Grok | Self::Agy => None,
        }
    }

    /// Whether dux chooses a new conversation's id before the CLI starts.
    pub(crate) const fn picks_id(self) -> bool {
        match self {
            Self::Claude => claude::PICKS_ID,
            Self::Codex => codex::PICKS_ID,
            Self::OpenCode => opencode::PICKS_ID,
            Self::Copilot => copilot::PICKS_ID,
            Self::Grok => grok::PICKS_ID,
            Self::Agy => agy::PICKS_ID,
        }
    }

    /// A new conversation's id, in the shape this CLI takes; `None` for a CLI
    /// that chooses its own.
    pub(crate) fn new_conversation_id(self) -> Option<ConversationId> {
        if !self.picks_id() {
            return None;
        }
        Some(match self {
            Self::OpenCode => opencode::new_id(),
            Self::Claude | Self::Codex | Self::Copilot | Self::Grok | Self::Agy => {
                ConversationId::new_uuid()
            }
        })
    }

    /// Whether every report of this CLI travels over the control socket, so
    /// that without one dux learns nothing of its conversations.
    pub(crate) const fn reports_only_over_socket(self) -> bool {
        match self {
            Self::Agy => true,
            Self::Claude | Self::Codex | Self::OpenCode | Self::Copilot | Self::Grok => false,
        }
    }

    /// Whether a reopen counts as opened only once a report names the conversation
    /// asked for, because this CLI opens a missing one without failing.
    pub(crate) const fn first_report_confirms_reopen(self) -> bool {
        match self {
            Self::OpenCode => opencode::FIRST_REPORT_CONFIRMS_REOPEN,
            Self::Grok => grok::FIRST_REPORT_CONFIRMS_REOPEN,
            Self::Agy => agy::FIRST_REPORT_CONFIRMS_REOPEN,
            Self::Claude | Self::Codex | Self::Copilot => false,
        }
    }

    /// Whether a reopen that finds nothing makes this CLI open another conversation,
    /// which its first report names even after the person typed.
    pub(crate) const fn missing_reopen_opens_another(self) -> bool {
        match self {
            Self::Grok => grok::MISSING_REOPEN_OPENS_ANOTHER,
            Self::Claude | Self::Codex | Self::OpenCode | Self::Copilot | Self::Agy => false,
        }
    }

    /// dux's arguments for a new conversation, after the person's own.
    pub(crate) fn create_args(self, id: Option<&ConversationId>) -> Vec<String> {
        match self {
            Self::Claude => claude::create_args(id),
            Self::Codex => codex::create_args(id),
            Self::OpenCode => opencode::create_args(id),
            Self::Copilot => copilot::create_args(id),
            Self::Grok => grok::create_args(id),
            Self::Agy => agy::create_args(id),
        }
    }

    /// dux's arguments to reopen `id`, after the person's own.
    pub(crate) fn reopen_args(self, id: &ConversationId) -> Vec<String> {
        match self {
            Self::Claude => claude::reopen_args(id),
            Self::Codex => codex::reopen_args(id),
            Self::OpenCode => opencode::reopen_args(id),
            Self::Copilot => copilot::reopen_args(id),
            Self::Grok => grok::reopen_args(id),
            Self::Agy => agy::reopen_args(id),
        }
    }

    /// Whether the last lines of a new conversation's run say that `id`, the
    /// id dux chose, already has a conversation, which then opens by that id.
    pub(crate) fn chosen_id_taken(self, id: &ConversationId, excerpt: &[String]) -> bool {
        match self {
            Self::Claude => claude::chosen_id_taken(id, excerpt),
            Self::Codex | Self::OpenCode | Self::Copilot | Self::Grok | Self::Agy => false,
        }
    }

    /// Whether a launch with the person's `args` may start again without dux's own
    /// options after the CLI refuses them: none of `args` would meet that refusal, and
    /// this dux has not left them out already.
    pub(crate) fn may_leave_out_duxs_options(self, args: &[String]) -> bool {
        match self {
            Self::Claude => claude::may_leave_out_plugin(args),
            Self::Grok => grok::may_leave_out_plugin(args),
            Self::Codex | Self::OpenCode | Self::Copilot | Self::Agy => false,
        }
    }

    /// Whether the last lines of a run say that the CLI refused to start with
    /// options of the kind dux adds.
    pub(crate) fn refused_duxs_options(self, excerpt: &[String]) -> bool {
        match self {
            Self::Claude => claude::sideload_refused(excerpt),
            Self::Grok => grok::plugin_refused(excerpt),
            Self::Codex | Self::OpenCode | Self::Copilot | Self::Agy => false,
        }
    }

    /// Leave dux's own options out of this CLI's launches while this dux runs; the
    /// first time, what the person is told.
    pub(crate) fn leave_out_duxs_options(self) -> Option<crate::prose::Prose> {
        match self {
            Self::Claude => claude::leave_out_plugin(),
            Self::Grok => grok::leave_out_plugin(),
            Self::Codex | Self::OpenCode | Self::Copilot | Self::Agy => None,
        }
    }

    /// Whether dux keeps this CLI's conversations only with its own options: Claude's
    /// hooks alone say what a tab shows, while Grok's list says it without them.
    pub(crate) const fn tracked_only_with_duxs_options(self) -> bool {
        match self {
            Self::Claude => true,
            Self::Codex | Self::OpenCode | Self::Copilot | Self::Grok | Self::Agy => false,
        }
    }

    /// Whether this dux leaves its own options out of this CLI's launches.
    pub(crate) fn duxs_options_left_out(self) -> bool {
        match self {
            Self::Claude => claude::plugin_left_out(),
            Self::Grok => grok::plugin_left_out(),
            Self::Codex | Self::OpenCode | Self::Copilot | Self::Agy => false,
        }
    }

    /// The name of the notice that this CLI starts without dux's own options,
    /// said once per run.
    pub(crate) fn without_duxs_options_notice(self) -> String {
        format!("without_duxs_options:{}", self.as_str())
    }

    /// The per-CLI part of the free `prepare_launch`; may write dux's files and run
    /// the CLI, so it runs on the launch's worker.
    pub(crate) fn prepare_launch(
        self,
        request: &mut crate::worker::AgentLaunchRequest,
        launch_env: &[(String, String)],
    ) -> LaunchPreparation {
        match self {
            Self::Claude => self.settle_plugin_args(request, claude::settle_args),
            Self::Codex => {
                LaunchPreparation::with_args(settle_duxs_args(request, codex::settle_args))
            }
            Self::Grok => self.settle_plugin_args(request, grok::settle_args),
            Self::OpenCode => {
                let args = request.plan.launch_args(&request.provider_config);
                opencode::prepare_launch(args, request, launch_env)
            }
            Self::Agy => agy::prepare_launch(request, launch_env),
            Self::Copilot => {
                LaunchPreparation::with_args(request.plan.launch_args(&request.provider_config))
            }
        }
    }

    /// The launch of `request` with dux's plugin folder joined by `settle`, which
    /// answers too what the person is told the first time the CLI starts without it.
    /// A CLI tracked only through the folder runs untracked when it is left out.
    fn settle_plugin_args(
        self,
        request: &mut crate::worker::AgentLaunchRequest,
        settle: fn(Vec<String>) -> plugin_folder::Settled,
    ) -> LaunchPreparation {
        let mut notice = None;
        let mut args = settle_duxs_args(request, |_, args| {
            let (args, said) = settle(args);
            notice = said;
            args
        });
        if self.tracked_only_with_duxs_options() && self.duxs_options_left_out() {
            request.run_untracked();
            args = request.plan.launch_args(&request.provider_config);
        }
        LaunchPreparation {
            warned_this_run: notice.map(|sentence| (self.without_duxs_options_notice(), sentence)),
            ..LaunchPreparation::with_args(args)
        }
    }

    /// For a CLI that keeps a list of its processes' open conversations, the
    /// follower of the list for this launch; building it touches no disk.
    pub(crate) fn follow_list(
        self,
        request: &crate::worker::AgentLaunchRequest,
    ) -> Option<grok::ListFollow> {
        match self {
            Self::Grok => Some(grok::follow_list(request)),
            Self::Claude | Self::Codex | Self::OpenCode | Self::Copilot | Self::Agy => None,
        }
    }

    /// The arguments a person types after the command to open `id` outside dux.
    pub fn resume_command_args(self, id: &ConversationId) -> Vec<String> {
        match self {
            Self::Claude => claude::resume_command_args(id),
            Self::Codex => codex::resume_command_args(id),
            Self::OpenCode => opencode::resume_command_args(id),
            Self::Copilot => copilot::resume_command_args(id),
            Self::Grok => grok::resume_command_args(id),
            Self::Agy => agy::resume_command_args(id),
        }
    }

    /// dux's variables for a launch whose secret is `secret`, applied last.
    pub(crate) fn launch_variables(self, secret: &str) -> Vec<(String, String)> {
        match self {
            Self::Claude => claude::launch_variables(secret),
            Self::Codex => codex::launch_variables(secret),
            Self::OpenCode => opencode::launch_variables(secret),
            Self::Copilot => copilot::launch_variables(secret),
            Self::Grok => grok::launch_variables(secret),
            Self::Agy => agy::launch_variables(secret),
        }
    }

    /// dux's arguments for continuing an agent's conversation from before once:
    /// after the person's `args` and before the provider's `resume_args`.
    pub(crate) fn continue_args(self) -> Vec<String> {
        match self {
            Self::Claude => claude::continue_args(),
            Self::Codex => codex::continue_args(),
            Self::OpenCode | Self::Copilot | Self::Grok | Self::Agy => Vec::new(),
        }
    }

    /// The first of the person's `args` that chooses a conversation or a mode
    /// without a screen, which turns tracking off for the provider.
    pub(crate) fn untracking_arg(self, args: &[String]) -> Option<UntrackingArg> {
        match self {
            Self::Claude => claude::untracking_arg(args),
            Self::Codex => codex::untracking_arg(args),
            Self::OpenCode => opencode::untracking_arg(args),
            Self::Copilot => copilot::untracking_arg(args),
            Self::Grok => grok::untracking_arg(args),
            Self::Agy => agy::untracking_arg(args),
        }
    }

    /// The `resume_args` that are the person's plain "continue", besides the
    /// shipped value: anything else turns tracking off once.
    pub(crate) fn plain_continue_args(self) -> &'static [&'static [&'static str]] {
        match self {
            Self::Claude => claude::PLAIN_CONTINUE,
            Self::Codex => codex::PLAIN_CONTINUE,
            Self::OpenCode => opencode::PLAIN_CONTINUE,
            Self::Copilot => copilot::PLAIN_CONTINUE,
            Self::Grok => grok::PLAIN_CONTINUE,
            Self::Agy => agy::PLAIN_CONTINUE,
        }
    }

    /// What the report helper does with this CLI's hook input: the report it
    /// posts and the text it prints.
    pub(crate) fn helper_answer(
        self,
        input: &serde_json::Value,
        env: &helper::HelperEnv,
    ) -> helper::HelperAnswer {
        #[cfg(any(test, feature = "test-support"))]
        if let Some(answer) = helper::test_answer(self, input) {
            return answer;
        }
        match self {
            Self::Claude => claude::helper_answer(input, env),
            Self::Codex => codex::helper_answer(input, env),
            Self::OpenCode => opencode::helper_answer(input, env),
            Self::Copilot => copilot::helper_answer(input, env),
            Self::Grok => grok::helper_answer(input, env),
            Self::Agy => agy::helper_answer(input, env),
        }
    }

    /// Whether the CLI waits for its hook's program to exit and its output to close, so the
    /// helper reports from its own process and becomes [`Self::command_to_become`].
    pub(crate) fn report_runs_apart(self) -> bool {
        match self {
            Self::Agy => true,
            Self::Claude | Self::Codex | Self::OpenCode | Self::Copilot | Self::Grok => false,
        }
    }

    /// The person's own command the report helper becomes, with the same
    /// input, when [`Self::report_runs_apart`].
    pub(crate) fn command_to_become(self) -> Option<String> {
        match self {
            Self::Agy => agy::command_to_become(),
            Self::Claude | Self::Codex | Self::OpenCode | Self::Copilot | Self::Grok => None,
        }
    }

    /// How dux words a reopen that ended before it opened, from the run's last
    /// lines.
    pub(crate) fn missing_wording(self, excerpt: &[String]) -> MissingWording {
        let sentences = match self {
            Self::Claude => claude::SENTENCES,
            Self::Codex => codex::SENTENCES,
            Self::OpenCode => opencode::SENTENCES,
            Self::Copilot => copilot::SENTENCES,
            Self::Grok => grok::SENTENCES,
            Self::Agy => agy::SENTENCES,
        };
        sentences
            .iter()
            .find(|(text, _)| excerpt_says(excerpt, text))
            .map_or(MissingWording::DidNotOpen, |(_, wording)| *wording)
    }
}

/// What a launch's worker settled before the CLI starts.
#[derive(Clone, Debug)]
pub(crate) struct LaunchPreparation {
    /// The whole argument list the CLI runs with.
    pub args: Vec<String>,
    /// More of dux's variables, applied after every other.
    pub env: Vec<(String, String)>,
    /// Set when the CLI says the conversation the launch reopens does not
    /// exist: nothing starts.
    pub missing: Option<MissingWording>,
    /// What the person is told about a part of the launch dux could not set up.
    pub warning: Option<crate::prose::Prose>,
    /// What the person is told once, under its name, about a part of the
    /// launch dux could not set up.
    pub said_once: Option<(String, crate::prose::Prose)>,
    /// A warning about a part of the launch dux could not set up, said under its
    /// name once while this dux runs.
    pub warned_this_run: Option<(String, crate::prose::Prose)>,
}

impl LaunchPreparation {
    /// A launch that runs with `args` and needs nothing else.
    pub(crate) fn with_args(args: Vec<String>) -> Self {
        Self {
            args,
            env: Vec::new(),
            missing: None,
            warning: None,
            said_once: None,
            warned_this_run: None,
        }
    }
}

/// The work `request` needs before its CLI starts: the person's arguments, then dux's,
/// then what a tracked CLI adds. Reads and writes files: call it from the launch's worker.
pub(crate) fn prepare_launch(
    request: &mut crate::worker::AgentLaunchRequest,
    launch_env: &[(String, String)],
) -> LaunchPreparation {
    match request.plan.cli.filter(|_| request.plan.start.is_tracked()) {
        Some(cli) => cli.prepare_launch(request, launch_env),
        None => LaunchPreparation::with_args(request.plan.launch_args(&request.provider_config)),
    }
}

/// The whole argument list of `request`, after `settle` has joined to dux's own
/// arguments in its plan what the CLI needs from dux's files.
fn settle_duxs_args(
    request: &mut crate::worker::AgentLaunchRequest,
    settle: impl FnOnce(&crate::config::ProviderCommandConfig, Vec<String>) -> Vec<String>,
) -> Vec<String> {
    let duxs = std::mem::take(&mut request.plan.args);
    request.plan.args = settle(&request.provider_config, duxs);
    request.plan.launch_args(&request.provider_config)
}

/// Test-only switches. Some tests of continuing an earlier conversation once
/// use Copilot's engine set-up, so they make Copilot act as a CLI that does.
#[cfg(test)]
pub(crate) mod test_hooks {
    thread_local! {
        /// Copilot continues an agent's earlier conversation once, on this thread.
        pub(crate) static COPILOT_CONTINUES: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_variable_is_read_as_text_only_when_set_and_text() {
        use std::os::unix::ffi::OsStringExt;
        let environment = vec![
            ("HOME".into(), "/home/me".into()),
            (
                "BYTES".into(),
                std::ffi::OsString::from_vec(vec![0xff, 0xfe]),
            ),
        ];
        assert_eq!(
            environment_text(&environment, "HOME").as_deref(),
            Some("/home/me")
        );
        assert_eq!(environment_text(&environment, "BYTES"), None);
        assert_eq!(environment_text(&environment, "ABSENT"), None);
    }

    #[test]
    fn versions_compare_by_number_and_not_by_text() {
        let v = |s: &str| Version::parse(s).unwrap();
        assert!(v("2.1.348") > v("2.1.99"));
        assert!(v("0.177.4") < v("0.178"));
        assert_eq!(v("1.5"), v("1.5.0"));
        assert_eq!(v("v2.4.4").to_string(), "2.4.4");
        assert_eq!(v("1.0.127.").to_string(), "1.0.127");
        assert_eq!(v("1.2.3-beta.1").to_string(), "1.2.3");
        assert_eq!(Version::parse("12"), None);
        assert_eq!(Version::parse("(Claude"), None);
    }

    /// macOS answers no session for a process that has exited, reaped or not, so
    /// the terminal's own child that has exited but is not reaped is placed in the
    /// session it leads, and every other process stays unplaced.
    #[test]
    fn an_exited_child_not_yet_reaped_is_placed_in_the_session_it_leads() {
        let gone = |_: u32| None;
        let sender =
            |payload: &[u8], leader| ArrivedReport::placed(payload.to_vec(), leader, &gone).sender;
        assert_eq!(sender(b"pid=40:argv=x", Some(40)), Some((40, Some(40))));
        assert_eq!(sender(b"pid=41:argv=x", Some(40)), Some((41, None)));
        assert_eq!(sender(b"pid=40:argv=x", None), Some((40, None)));
    }

    #[test]
    fn only_the_listed_marks_and_the_report_prefix_are_removed() {
        let removed =
            marks_to_remove(["DUX_REPORT_TOKEN", "DUX_HOME", "CLAUDE_CONFIG_DIR", "PATH"]);
        assert!(removed.iter().any(|name| name == "DUX_REPORT_TOKEN"));
        assert!(removed.iter().any(|name| name == "OSC7577_TOKEN"));
        for kept in ["DUX_HOME", "CLAUDE_CONFIG_DIR", "PATH"] {
            assert!(!removed.iter().any(|name| name == kept), "{kept} is kept");
        }
    }
}
