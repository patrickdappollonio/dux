//! How dux keeps the conversations of the CLIs it knows, apart from any one CLI:
//! reports, the report helper and its launcher, recognising a command, and the
//! variables a launch must not inherit from the dux that starts it. A CLI is known
//! by its own answer to `--version` (see [`recognise`]); any other command runs as
//! configured.

pub mod helper;
pub mod launcher;
pub mod recognise;
pub mod report;

use std::fmt;

use crate::known_cli::KnownCli;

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

    /// The version whose parts are `parts`.
    pub(crate) fn new(parts: &[u32]) -> Self {
        Self(parts.to_vec())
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
        self.cli
            .first_tracked_version()
            .is_some_and(|first| self.version >= first)
    }
}

/// The variable a CLI dux does not know sets to mark the programs it starts as inside
/// one of its conversations; each known CLI names its own marks.
const OTHER_MARK: &str = "OMPCODE";

/// The beginning of the variables an outer dux gives a launch to report its
/// conversation with.
const INHERITED_MARK_PREFIX: &str = "DUX_REPORT_";

/// The variables a launch must not inherit: each CLI's marks, which a CLI started in a tab
/// would take for its own, and each `inherited` outer-dux report variable. Removed before the
/// person's `[env]` applies, so a mark set there stays.
pub(crate) fn marks_to_remove<'a>(inherited: impl IntoIterator<Item = &'a str>) -> Vec<String> {
    crate::known_cli::conversation_marks()
        .chain([OTHER_MARK])
        .map(str::to_string)
        .chain(
            inherited
                .into_iter()
                .filter(|name| name.starts_with(INHERITED_MARK_PREFIX))
                .map(str::to_string),
        )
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

/// What dux will do about a tab's conversation when the tab closes, as the close-tab
/// confirmation tells it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ConversationOnClose {
    /// dux shows the command that opens the conversation once the tab closes.
    CommandShown,
    /// dux has no command to show: the conversation is only in the CLI's own history.
    CliHistoryOnly,
}

/// What the close-tab confirmation says becomes of the tab's conversation: one
/// dux has a command for is named, with that command, once the tab closes; any
/// other stays only in the CLI's own history.
pub fn close_tab_conversation_prose(on_close: ConversationOnClose) -> crate::prose::Prose {
    crate::prose::Prose::new().text(match on_close {
        ConversationOnClose::CommandShown => {
            "The conversation stays in the CLI: once the tab closes, dux shows the command \
             that opens it again."
        }
        ConversationOnClose::CliHistoryOnly => {
            "The conversation stays in the CLI's own history, and a new tab starts fresh, so \
             use the CLI's own history command to get back to it."
        }
    })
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
pub(crate) fn excerpt_says(excerpt: &[String], sentence: &str) -> bool {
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
pub(crate) fn first_untracking_arg_or_subcommand(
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
pub(crate) fn environment_text(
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
pub(crate) fn settle_duxs_args(
    request: &mut crate::worker::AgentLaunchRequest,
    settle: impl FnOnce(&crate::config::ProviderCommandConfig, Vec<String>) -> Vec<String>,
) -> Vec<String> {
    let duxs = std::mem::take(&mut request.plan.args);
    request.plan.args = settle(&request.provider_config, duxs);
    request.plan.launch_args(&request.provider_config)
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
        assert!(
            removed.iter().any(|name| name == "OMPCODE"),
            "a CLI dux does not know marks its programs with it"
        );
        for kept in ["DUX_HOME", "CLAUDE_CONFIG_DIR", "PATH"] {
            assert!(!removed.iter().any(|name| name == kept), "{kept} is kept");
        }
    }
}
