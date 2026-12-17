//! What dux asks a CLI it knows. Each CLI answers in its own file, by
//! implementing [`Cli`], and [`Conversations`] when dux keeps its conversations.
//! `README.md` beside this file says how to add one.

use serde_json::Value;

use super::plugin_folder::PluginFolder;
use crate::config::WebDragDropPaste;
use crate::conversation::helper::{HelperAnswer, HelperEnv};
use crate::conversation::{
    ConversationId, LaunchPreparation, MissingWording, Report, UntrackingArg, Version,
};
use crate::worker::AgentLaunchRequest;

/// One CLI dux knows: what dux does differently for it than for any other command.
/// Only the two names, and in a test build [`Self::samples`], are required. Every
/// default is what dux does for a command it does not know, but [`Self::version_in`],
/// which dux asks only a command it knows, and [`Self::launch_variables`], which only
/// a launch whose conversations dux keeps asks for.
pub(super) trait Cli: std::fmt::Debug + Sync {
    /// The word for it in a `cli` setting, in the database and in its reports; also
    /// its command's usual file name.
    fn name(&self) -> &'static str;

    /// Its own name, for a sentence.
    fn display_name(&self) -> &'static str;

    /// Other file names it installs itself under, which dux asks for their version
    /// as it asks a command of its own name; by default none.
    fn other_command_names(&self) -> &'static [&'static str] {
        &[]
    }

    /// Its version, when `words`, the first line of a `--version` answer, is its
    /// own; `asked_as` says whether the command dux asked has one of its file names.
    /// By default the line is its name and then the version.
    fn version_in(&self, words: &[&str], _asked_as: AskedAs) -> Option<Version> {
        match words {
            [name, version, ..] if *name == self.name() => Version::parse(version),
            _ => None,
        }
    }

    /// The variables of its own it gets from dux's environment, a trailing `*`
    /// marking a beginning; by default none.
    fn own_variables(&self) -> &'static [&'static str] {
        &[]
    }

    /// The variables it sets to mark the programs it starts as inside one of its
    /// conversations, which no launch of any CLI inherits; by default none.
    fn conversation_marks(&self) -> &'static [&'static str] {
        &[]
    }

    /// What keeps it from updating itself inside dux; by default nothing.
    fn update_switch(&self) -> UpdateSwitch {
        UpdateSwitch::default()
    }

    /// The provider block dux ships for it, named by [`Self::name`]; by default none.
    fn shipped_provider(&self) -> Option<ShippedProvider> {
        None
    }

    /// Whether its running tab goes on in its working copy by itself when dux makes
    /// the folder again; by default it cannot.
    fn follows_recreated_folder(&self) -> bool {
        false
    }

    /// The most characters of a pasted path it still takes as a file; by default
    /// there is no limit.
    fn attachment_char_limit(&self) -> Option<usize> {
        None
    }

    /// Whether it asks the person once to approve dux's hook, which gives its
    /// provider the `approval_hook` setting; by default it does not.
    fn hook_needs_approval(&self) -> bool {
        false
    }

    /// dux's folder it loads with `--plugin-dir`; by default none.
    fn plugin_folder(&self) -> Option<&'static PluginFolder> {
        None
    }

    /// dux's variables for a launch whose secret is `secret`, applied after every
    /// other; by default the ones dux's report helper reads.
    fn launch_variables(&self, secret: &str) -> Vec<(String, String)> {
        crate::conversation::report::report_variables(secret)
    }

    /// The last work before it starts, on the launch's worker, which may write dux's
    /// files and run the CLI. By default dux's plugin folder joins the arguments
    /// when the CLI has one, and the launch otherwise runs as planned.
    fn prepare_launch(
        &self,
        request: &mut AgentLaunchRequest,
        _launch_env: &[(String, String)],
    ) -> LaunchPreparation {
        match self.plugin_folder() {
            Some(folder) => folder.prepare_launch(self.name(), request),
            None => {
                LaunchPreparation::with_args(request.plan.launch_args(&request.provider_config))
            }
        }
    }

    /// What follows a file or a list it keeps, for one launch; building it touches
    /// no disk. By default nothing does.
    fn follow(&self, _request: &AgentLaunchRequest) -> Option<Box<dyn Follow>> {
        None
    }

    /// The number of the `OSC` sequence it reports in, which the terminal's reader
    /// keeps whole however long it is; by default none.
    fn report_osc(&self) -> Option<&'static str> {
        None
    }

    /// Whether a window title it set, `text`, is a report of its own. Asked on the
    /// terminal's reader for every title, so it looks at the text only; by default
    /// none is.
    fn is_report_title(&self, _text: &[u8]) -> bool {
        false
    }

    /// What the text of a report of its own in its terminal says, checked against
    /// the launch's `secret`; by default nothing dux reads.
    fn read_report(&self, _text: &[u8], _secret: &str) -> TerminalReport {
        TerminalReport::Unread
    }

    /// What its hook's `input` says: the report dux's helper posts and the text it
    /// prints. By default neither.
    fn read_hook(&self, _input: &Value, _env: &HelperEnv) -> HelperAnswer {
        HelperAnswer::default()
    }

    /// Whether it waits for its hook's program to exit and its output to close, so
    /// the helper reports from a process of its own and becomes
    /// [`Self::command_to_become`]; by default not.
    fn report_runs_apart(&self) -> bool {
        false
    }

    /// The person's own command the helper becomes when [`Self::report_runs_apart`];
    /// by default none, and the helper exits.
    fn command_to_become(&self) -> Option<String> {
        None
    }

    /// How dux starts and reopens its conversations; by default dux keeps none and
    /// runs it as configured.
    fn conversations(&self) -> Option<&dyn Conversations> {
        None
    }

    /// Which of its `OSC 7501` records speaks for its tab; by default the one
    /// without an id.
    fn own_record(&self) -> OwnRecord {
        OwnRecord::default()
    }

    /// Whether the status dux's own plugin or hook reports for it comes before its
    /// `OSC 7501` records; by default it counts only while no record ever came.
    fn told_status(&self) -> ToldStatus {
        ToldStatus::default()
    }

    /// How long the end of a turn must last before the turn counts as finished; by
    /// default it counts at once.
    fn turn_end_settles_in(&self) -> std::time::Duration {
        std::time::Duration::ZERO
    }

    /// What a notification it sends while its record says working means; by
    /// default nothing.
    fn notice_while_working(&self) -> NoticeWhileWorking {
        NoticeWhileWorking::default()
    }

    /// Variables of dux's own environment none of its launches gets; by default
    /// none.
    fn withheld_variables(&self) -> &'static [&'static str] {
        &[]
    }

    /// What it sends and writes, recorded from the real CLI, which the conformance
    /// test reads it with. It has no default, so a CLI without samples does not build
    /// under `cargo test`.
    #[cfg(test)]
    fn samples(&self) -> Samples;
}

/// What a CLI sends and writes, recorded from the real CLI. Samples prove that dux
/// reads them; only a run of the CLI proves that it still sends them.
#[cfg(test)]
pub(super) struct Samples {
    /// The first line of its `--version` answer.
    pub(super) version_line: &'static str,
    /// The version that line gives.
    pub(super) version: &'static str,
    /// Its reports, each with what dux reads from it.
    pub(super) reports: Vec<ReportSample>,
    /// Inputs of its hook that dux reads nothing from, such as an event dux does not
    /// follow or a subagent's.
    pub(super) unread: Vec<Value>,
    /// What writes the files it puts into dux's reporters folder in a home, `None`
    /// for a CLI that puts none there.
    pub(super) reporters: Option<WritesReporters>,
}

/// What writes a CLI's files into dux's reporters folder in `home`.
#[cfg(test)]
pub(super) type WritesReporters =
    fn(
        home: &std::path::Path,
    ) -> Result<std::path::PathBuf, crate::conversation::launcher::LauncherRefused>;

#[cfg(test)]
impl Samples {
    /// The samples of a CLI that sends no report and writes no file: its `--version`
    /// line and the version it gives.
    pub(super) fn version(version_line: &'static str, version: &'static str) -> Self {
        Self {
            version_line,
            version,
            reports: Vec::new(),
            unread: Vec::new(),
            reporters: None,
        }
    }
}

/// One report a CLI sends, and what dux reads from it.
#[cfg(test)]
pub(super) struct ReportSample {
    /// What the CLI sends.
    pub(super) sent: Sent,
    /// What it says is on screen.
    pub(super) shows: crate::conversation::ReportEvent,
    /// Whether it says the person chose the conversation.
    pub(super) chosen: bool,
    /// What it says the conversation is doing, when it says.
    pub(super) status: Option<crate::conversation::report::TurnStatus>,
}

#[cfg(test)]
impl ReportSample {
    /// A report that conversation `id` is on screen and holds a message.
    pub(super) fn used(sent: Sent, id: &str) -> Self {
        let id = ConversationId::parse(id).expect("a sample names a valid id");
        Self::of(
            sent,
            crate::conversation::ReportEvent::Showing { id, used: true },
        )
    }

    /// A report that conversation `id` is on screen and holds no message yet.
    pub(super) fn unused(sent: Sent, id: &str) -> Self {
        let id = ConversationId::parse(id).expect("a sample names a valid id");
        Self::of(
            sent,
            crate::conversation::ReportEvent::Showing { id, used: false },
        )
    }

    /// A report that no conversation is on screen.
    pub(super) fn nothing_open(sent: Sent) -> Self {
        Self::of(sent, crate::conversation::ReportEvent::NothingOpen)
    }

    fn of(sent: Sent, shows: crate::conversation::ReportEvent) -> Self {
        Self {
            sent,
            shows,
            chosen: false,
            status: None,
        }
    }

    /// This report, saying that the person chose the conversation.
    pub(super) fn chosen(self) -> Self {
        Self {
            chosen: true,
            ..self
        }
    }

    /// This report, saying that the conversation is doing `status`.
    pub(super) fn saying(self, status: crate::conversation::report::TurnStatus) -> Self {
        Self {
            status: Some(status),
            ..self
        }
    }
}

/// How a CLI sends a report.
#[cfg(test)]
pub(super) enum Sent {
    /// The input its hook gives dux's helper, which [`Cli::read_hook`] answers.
    Hook(Value),
    /// The text of a title or of its [`Cli::report_osc`] sequence, signed with `secret`.
    Terminal {
        /// The text, without the sequence around it.
        text: String,
        /// The secret the CLI signed it with.
        secret: &'static str,
    },
}

/// Which of a tab's `OSC 7501` records speaks for the tab itself.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) enum OwnRecord {
    /// The record without an id; every record counts.
    #[default]
    Root,
    /// The record whose id is the tab's conversation, and the records beneath
    /// that id: no other record speaks for the tab.
    Conversation,
}

/// Where the status dux's own plugin or hook reports stands against the CLI's
/// `OSC 7501` records.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) enum ToldStatus {
    /// It counts only while the CLI has sent no record since its launch.
    #[default]
    WithoutRecords,
    /// It counts whenever it says something; the records count while it does not.
    BeforeRecords,
}

/// What a notification a CLI sends while its record says working means.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) enum NoticeWhileWorking {
    /// Nothing: its records say everything.
    #[default]
    DecidesNothing,
    /// A question that waits for the person while the CLI works on.
    Question,
}

/// How dux starts, reopens and continues a CLI's conversations. The first five
/// have no default: a CLI whose conversations dux keeps answers them together.
pub(super) trait Conversations: Sync {
    /// The oldest version whose conversations dux keeps, the one its behaviour was
    /// tried on; an older one runs as configured.
    fn first_version(&self) -> Version;

    /// dux's arguments for a new conversation, after the person's own, under `id`
    /// when dux chose one.
    fn create_args(&self, id: Option<&ConversationId>) -> Vec<String>;

    /// dux's arguments to reopen `id`, after the person's own.
    fn reopen_args(&self, id: &ConversationId) -> Vec<String>;

    /// The first of the person's `args` that chooses a conversation or a mode
    /// without a screen, which turns keeping its conversations off.
    fn untracking_arg(&self, args: &[String]) -> Option<UntrackingArg>;

    /// What an agent that ran it before dux kept its conversations does once.
    fn agent_from_before(&self) -> FromBefore;

    /// The id of a new conversation, `None` for a CLI that chooses its own; by
    /// default a new UUID.
    fn new_id(&self) -> Option<ConversationId> {
        Some(ConversationId::new_uuid())
    }

    /// What a person types after the command to open `id` outside dux; by default
    /// [`Self::reopen_args`].
    fn resume_command_args(&self, id: &ConversationId) -> Vec<String> {
        self.reopen_args(id)
    }

    /// dux's arguments before the provider's `resume_args` when an agent from before
    /// continues once; by default none.
    fn continue_args(&self) -> Vec<String> {
        Vec::new()
    }

    /// The `resume_args` that are its plain "continue", besides the shipped value;
    /// by default none.
    fn plain_continue(&self) -> &'static [&'static [&'static str]] {
        &[]
    }

    /// What it does when the conversation a reopen asks for does not exist; by
    /// default it exits.
    fn missing_reopen(&self) -> MissingReopen {
        MissingReopen::Exits
    }

    /// What it says when a conversation does not open, and how dux words each; by
    /// default none, so dux says the conversation did not open.
    fn missing_sentences(&self) -> &'static [(&'static str, MissingWording)] {
        &[]
    }

    /// Whether a run's last lines say that `id`, which dux chose, already has a
    /// conversation; by default never.
    fn says_id_taken(&self, _id: &ConversationId, _last_lines: &[String]) -> bool {
        false
    }

    /// Whether dux learns of its conversations only over the control socket; by
    /// default not.
    fn needs_control_socket(&self) -> bool {
        false
    }
}

/// Which CLI dux asked a command for its version as: the one its file name names.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum AskedAs {
    /// This CLI: the command has one of its file names.
    ThisCli,
    /// Another CLI, or the one a `cli` setting names.
    AnotherCli,
}

/// What keeps a CLI from updating itself inside dux.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(super) struct UpdateSwitch {
    /// The options on its command line, for its launches and its version check.
    pub(super) args: &'static [&'static str],
    /// The variable and its value, which every version check gets.
    pub(super) variable: Option<(&'static str, &'static str)>,
}

/// The provider block dux ships for a CLI: its command is the CLI's name, with no
/// arguments of the person's, and dux keeps its conversations and shows its status.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(super) struct ShippedProvider {
    /// The arguments that continue the folder's last conversation; `None` for a CLI
    /// whose "continue" is not the folder's.
    pub(super) resume_args: Option<&'static [&'static str]>,
    /// How long a resumed start may show nothing before dux starts it fresh.
    pub(super) resume_wait_timeout_ms: Option<u64>,
    /// What the person runs to install it.
    pub(super) install_hint: Option<&'static str>,
    /// How a dropped file's path is pasted into it.
    pub(super) web_dragdrop_paste: WebDragDropPaste,
    /// What dux does with a block of that name the person already has.
    pub(super) own_block: OwnBlock,
}

/// What dux does with a provider block the person already has under the name of a
/// block it ships.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(super) enum OwnBlock {
    /// It is left as written.
    #[default]
    LeftAsWritten,
    /// The shipped resume, drop-paste and conversation settings it leaves unset are
    /// filled in.
    UnsetFilledIn,
}

/// What a report of its own a CLI's terminal carried says.
#[derive(Debug)]
pub(crate) enum TerminalReport {
    /// A report of its conversation, or why it does not read.
    Read(Result<Report, String>),
    /// A title the CLI's follow state reads.
    Title,
    /// Nothing dux reads.
    Unread,
}

/// What one launch learns from a file or a list its CLI keeps.
pub(crate) trait Follow: std::fmt::Debug + Send {
    /// The report of what was read since the last take; `in_tab` says whether a
    /// process is the tab's.
    fn take_report(&mut self, in_tab: &dyn Fn(u32) -> bool) -> Option<Report>;

    /// Whether what was read last names `id` in the tab's process session.
    fn names(&self, id: &ConversationId) -> bool;
}

/// What an agent that ran a CLI before dux kept its conversations does at its
/// first launch since.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum FromBefore {
    /// It continues its earlier conversation once, with the CLI's own "continue".
    Continues,
    /// It starts a new conversation.
    StartsNew {
        /// What a person types inside the CLI to pick one of its earlier
        /// conversations.
        earlier_list: Option<&'static str>,
    },
}

impl FromBefore {
    /// Whether the agent continues its earlier conversation once.
    pub(super) const fn continues(self) -> bool {
        match self {
            Self::Continues => true,
            Self::StartsNew { .. } => false,
        }
    }

    /// What a person types inside the CLI to pick one of its earlier conversations,
    /// for an agent that starts new.
    pub(super) const fn earlier_list(self) -> Option<&'static str> {
        match self {
            Self::Continues => None,
            Self::StartsNew { earlier_list } => earlier_list,
        }
    }
}

/// What a CLI does when the conversation a reopen asks for does not exist.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum MissingReopen {
    /// It exits, and its last lines say why.
    Exits,
    /// It stays open without the conversation, saying nothing.
    StaysOpen,
    /// It stays open on another conversation of its own, which its first report
    /// names even after the person typed.
    OpensAnother,
}

impl MissingReopen {
    /// Whether a reopen counts as opened only once a report names the conversation
    /// asked for.
    pub(super) const fn first_report_confirms(self) -> bool {
        match self {
            Self::Exits => false,
            Self::StaysOpen | Self::OpensAnother => true,
        }
    }

    /// Whether the CLI opens another conversation in its place.
    pub(super) const fn opens_another(self) -> bool {
        match self {
            Self::OpensAnother => true,
            Self::Exits | Self::StaysOpen => false,
        }
    }
}
