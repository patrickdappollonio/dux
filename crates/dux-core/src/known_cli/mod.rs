//! The agent CLIs whose command lines dux builds. Each answers dux's questions in its
//! own file, through the traits in [`interface`]; any other command runs as configured.

pub mod agy;
pub mod claude;
pub mod codex;
pub mod copilot;
pub mod grok;
mod interface;
pub mod opencode;
mod plugin_folder;

use std::fmt;

use crate::config::ProviderCommandConfig;
use crate::conversation::{
    ConversationId, LaunchPreparation, MissingWording, UntrackingArg, Version, excerpt_says, helper,
};
pub(crate) use interface::{
    AskedAs, Follow, NoticeWhileWorking, OwnRecord, TerminalReport, ToldStatus,
};
use interface::{Cli, Conversations, OwnBlock};

/// A CLI dux knows and builds command lines for: a pointer to its answers, equal,
/// ordered, hashed and printed by its name.
#[derive(Clone, Copy)]
pub struct KnownCli(&'static dyn Cli);

impl KnownCli {
    /// Every known CLI, in the order the docs list them.
    pub const ALL: &'static [Self] = &[
        claude::CLI,
        codex::CLI,
        opencode::CLI,
        copilot::CLI,
        grok::CLI,
        agy::CLI,
    ];

    /// The CLI whose answers `cli` gives.
    const fn new(cli: &'static dyn Cli) -> Self {
        Self(cli)
    }

    /// How dux keeps this CLI's conversations; `None` for a CLI it runs as configured.
    fn conversations(self) -> Option<&'static dyn Conversations> {
        self.0.conversations()
    }

    /// The name a `cli` setting uses for this CLI, which is also its command's
    /// usual file name.
    pub fn as_str(self) -> &'static str {
        self.0.name()
    }

    /// The CLI a `cli` setting names, matched exactly.
    pub fn by_name(name: &str) -> Option<Self> {
        let found = Self::ALL.iter().copied().find(|cli| cli.as_str() == name);
        #[cfg(test)]
        let found = found.or_else(|| stand_ins::by_name(name));
        found
    }

    /// The CLI's own name, for a sentence.
    pub fn display_name(self) -> &'static str {
        self.0.display_name()
    }

    /// The oldest version whose conversations dux tracks: the version each CLI's
    /// behaviour was tried on. An older one, and any version of a CLI whose
    /// conversations dux does not keep, runs as an untracked command.
    pub fn first_tracked_version(self) -> Option<Version> {
        self.conversations().map(Conversations::first_version)
    }

    /// Whether dux keeps this CLI's conversations at any version.
    pub(crate) fn keeps_conversations(self) -> bool {
        self.conversations().is_some()
    }

    /// The command-line options that keep this CLI from updating itself.
    /// The CLIs whose switch is a variable return none; see [`update_switch_variables`].
    pub(crate) fn update_switch_args(self) -> &'static [&'static str] {
        self.0.update_switch().args
    }

    /// Other file names this CLI installs itself under.
    pub(crate) fn other_command_names(self) -> &'static [&'static str] {
        self.0.other_command_names()
    }

    /// This CLI's version, when `words`, the first line of a `--version` answer, is
    /// its own; `asked_as` says whether the command asked has one of its file names.
    pub(crate) fn version_in(self, words: &[&str], asked_as: AskedAs) -> Option<Version> {
        self.0.version_in(words, asked_as)
    }

    /// The variables of its own this CLI gets from dux's environment; a trailing `*`
    /// marks a beginning.
    pub fn own_variables(self) -> &'static [&'static str] {
        self.0.own_variables()
    }

    /// The variables this CLI sets to mark the programs it starts as inside one of
    /// its conversations.
    pub(crate) fn conversation_marks(self) -> &'static [&'static str] {
        self.0.conversation_marks()
    }

    /// The provider block dux ships for this CLI, under its name.
    pub(crate) fn shipped_provider(self) -> Option<ProviderCommandConfig> {
        let shipped = self.0.shipped_provider()?;
        let strings = |words: &[&str]| words.iter().map(ToString::to_string).collect();
        Some(ProviderCommandConfig {
            command: self.as_str().to_string(),
            args: Vec::new(),
            resume_args: shipped.resume_args.map(strings),
            resume_wait_timeout_ms: shipped.resume_wait_timeout_ms,
            install_hint: shipped.install_hint.map(str::to_string),
            forward_scroll: crate::config::ScrollForwarding::Auto,
            web_dragdrop_paste: Some(shipped.web_dragdrop_paste.as_str().to_string()),
            cli: None,
            track_conversations: Some(true),
            track_status: Some(true),
            approval_hook: self.hook_needs_approval().then_some(true),
        })
    }

    /// Whether the settings a person's own block of this CLI's shipped name leaves
    /// unset are filled in from the shipped block.
    pub(crate) fn fills_unset_in_own_block(self) -> bool {
        self.0
            .shipped_provider()
            .is_some_and(|shipped| shipped.own_block == OwnBlock::UnsetFilledIn)
    }

    /// Whether this CLI's running tab goes on in its working copy by itself when dux
    /// makes the folder again.
    pub(crate) fn follows_recreated_folder(self) -> bool {
        self.0.follows_recreated_folder()
    }

    /// The most characters of a pasted path this CLI still takes as a file.
    pub fn attachment_char_limit(self) -> Option<usize> {
        self.0.attachment_char_limit()
    }

    /// Whether this CLI asks the person once to approve dux's hook, which gives its
    /// provider the `approval_hook` setting.
    pub fn hook_needs_approval(self) -> bool {
        self.0.hook_needs_approval()
    }

    /// The number of the `OSC` sequence this CLI reports in.
    pub(crate) fn report_osc(self) -> Option<&'static str> {
        self.0.report_osc()
    }

    /// Whether a window title this CLI set is a report of its own.
    pub(crate) fn is_report_title(self, text: &[u8]) -> bool {
        self.0.is_report_title(text)
    }

    /// What the text of a report of this CLI's own in its terminal says, checked
    /// against the launch's `secret`.
    pub(crate) fn read_report(self, text: &[u8], secret: &str) -> TerminalReport {
        self.0.read_report(text, secret)
    }

    /// Which of this CLI's `OSC 7501` records speaks for its tab.
    pub(crate) fn own_record(self) -> OwnRecord {
        self.0.own_record()
    }

    /// Where the status dux's own plugin or hook reports for this CLI stands
    /// against its records.
    pub(crate) fn told_status(self) -> ToldStatus {
        self.0.told_status()
    }

    /// How long the end of this CLI's turn must last before it counts as finished.
    pub(crate) fn turn_end_settles_in(self) -> std::time::Duration {
        self.0.turn_end_settles_in()
    }

    /// What a notification this CLI sends while its record says working means.
    pub(crate) fn notice_while_working(self) -> NoticeWhileWorking {
        self.0.notice_while_working()
    }

    /// Variables of dux's own environment no launch of this CLI gets.
    pub(crate) fn withheld_variables(self) -> &'static [&'static str] {
        self.0.withheld_variables()
    }
}

/// The variables that keep the CLIs whose switch is a variable from updating
/// themselves. Each is read by one CLI only, so a version check sets them all.
pub(crate) fn update_switch_variables() -> impl Iterator<Item = (&'static str, &'static str)> {
    KnownCli::ALL
        .iter()
        .filter_map(|cli| cli.0.update_switch().variable)
}

/// The variables of every CLI that mark the programs it starts as inside one of its
/// conversations.
pub(crate) fn conversation_marks() -> impl Iterator<Item = &'static str> {
    KnownCli::ALL
        .iter()
        .flat_map(|cli| cli.conversation_marks().iter().copied())
}

impl PartialEq for KnownCli {
    fn eq(&self, other: &Self) -> bool {
        self.as_str() == other.as_str()
    }
}

impl Eq for KnownCli {}

impl PartialOrd for KnownCli {
    fn partial_cmp(&self, other: &Self) -> Option<std::cmp::Ordering> {
        Some(self.cmp(other))
    }
}

impl Ord for KnownCli {
    fn cmp(&self, other: &Self) -> std::cmp::Ordering {
        self.as_str().cmp(other.as_str())
    }
}

impl std::hash::Hash for KnownCli {
    fn hash<H: std::hash::Hasher>(&self, state: &mut H) {
        self.as_str().hash(state);
    }
}

impl fmt::Debug for KnownCli {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_tuple("KnownCli").field(&self.as_str()).finish()
    }
}

impl fmt::Display for KnownCli {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

/// What dux asks a CLI. A CLI whose conversations dux does not keep answers each
/// question about them with no arguments, no id, `false` or `None`, except
/// [`Self::missing_wording`], which says that the conversation did not open.
impl KnownCli {
    /// Whether an agent that ran this CLI before dux kept ids continues its
    /// earlier conversation once.
    pub(crate) fn continues_from_before(self) -> bool {
        self.conversations()
            .is_some_and(|conversations| conversations.agent_from_before().continues())
    }

    /// What a person types inside the CLI to pick one of its own earlier
    /// conversations, for a CLI whose agents from before start new.
    pub(crate) fn earlier_conversations_command(self) -> Option<&'static str> {
        self.conversations()
            .and_then(|conversations| conversations.agent_from_before().earlier_list())
    }

    /// A new conversation's id, in the shape this CLI takes; `None` for a CLI
    /// that chooses its own.
    pub(crate) fn new_conversation_id(self) -> Option<ConversationId> {
        self.conversations().and_then(Conversations::new_id)
    }

    /// Whether every report of this CLI travels over the control socket, so
    /// that without one dux learns nothing of its conversations.
    pub(crate) fn reports_only_over_socket(self) -> bool {
        self.conversations()
            .is_some_and(Conversations::needs_control_socket)
    }

    /// Whether a reopen counts as opened only once a report names the conversation
    /// asked for, because this CLI opens a missing one without failing.
    pub(crate) fn first_report_confirms_reopen(self) -> bool {
        self.conversations()
            .is_some_and(|conversations| conversations.missing_reopen().first_report_confirms())
    }

    /// Whether a reopen that finds nothing makes this CLI open another conversation,
    /// which its first report names even after the person typed.
    pub(crate) fn missing_reopen_opens_another(self) -> bool {
        self.conversations()
            .is_some_and(|conversations| conversations.missing_reopen().opens_another())
    }

    /// dux's arguments for a new conversation, after the person's own.
    pub(crate) fn create_args(self, id: Option<&ConversationId>) -> Vec<String> {
        self.conversations()
            .map_or_else(Vec::new, |conversations| conversations.create_args(id))
    }

    /// dux's arguments to reopen `id`, after the person's own.
    pub(crate) fn reopen_args(self, id: &ConversationId) -> Vec<String> {
        self.conversations()
            .map_or_else(Vec::new, |conversations| conversations.reopen_args(id))
    }

    /// Whether the last lines of a new conversation's run say that `id`, the
    /// id dux chose, already has a conversation, which then opens by that id.
    pub(crate) fn chosen_id_taken(self, id: &ConversationId, excerpt: &[String]) -> bool {
        self.conversations()
            .is_some_and(|conversations| conversations.says_id_taken(id, excerpt))
    }

    /// Whether a launch with the person's `args` may start again without dux's own
    /// options after the CLI refuses them: none of `args` would meet that refusal, and
    /// this dux has not left them out already.
    pub(crate) fn may_leave_out_duxs_options(self, args: &[String]) -> bool {
        self.0
            .plugin_folder()
            .is_some_and(|folder| folder.may_leave_out(args))
    }

    /// Whether the last lines of a run say that the CLI refused to start with
    /// options of the kind dux adds.
    pub(crate) fn refused_duxs_options(self, excerpt: &[String]) -> bool {
        self.0
            .plugin_folder()
            .is_some_and(|folder| folder.refused(excerpt))
    }

    /// Leave dux's own options out of this CLI's launches while this dux runs; the
    /// first time, what the person is told.
    pub(crate) fn leave_out_duxs_options(self) -> Option<crate::prose::Prose> {
        self.0
            .plugin_folder()
            .and_then(plugin_folder::PluginFolder::leave_out)
    }

    /// Whether dux keeps this CLI's conversations only with its own options: Claude's
    /// hooks alone say what a tab shows, while Grok's list says it without them.
    pub(crate) fn tracked_only_with_duxs_options(self) -> bool {
        self.0
            .plugin_folder()
            .is_some_and(plugin_folder::PluginFolder::conversations_need_it)
    }

    /// Whether this dux leaves its own options out of this CLI's launches.
    pub(crate) fn duxs_options_left_out(self) -> bool {
        self.0
            .plugin_folder()
            .is_some_and(plugin_folder::PluginFolder::left_out)
    }

    /// The name of the notice that this CLI starts without dux's own options,
    /// said once per run.
    pub(crate) fn without_duxs_options_notice(self) -> String {
        without_duxs_options_notice(self.as_str())
    }

    /// The per-CLI part of the free `prepare_launch`; may write dux's files and run
    /// the CLI, so it runs on the launch's worker.
    pub(crate) fn prepare_launch(
        self,
        request: &mut crate::worker::AgentLaunchRequest,
        launch_env: &[(String, String)],
    ) -> LaunchPreparation {
        self.0.prepare_launch(request, launch_env)
    }

    /// What follows a file or a list this CLI keeps, for one launch; building it
    /// touches no disk.
    pub(crate) fn follow(
        self,
        request: &crate::worker::AgentLaunchRequest,
    ) -> Option<Box<dyn Follow>> {
        self.0.follow(request)
    }

    /// The arguments a person types after the command to open `id` outside dux.
    pub fn resume_command_args(self, id: &ConversationId) -> Vec<String> {
        self.conversations().map_or_else(Vec::new, |conversations| {
            conversations.resume_command_args(id)
        })
    }

    /// dux's variables for a launch whose secret is `secret`, applied last.
    pub(crate) fn launch_variables(self, secret: &str) -> Vec<(String, String)> {
        self.0.launch_variables(secret)
    }

    /// dux's arguments for continuing an agent's conversation from before once:
    /// after the person's `args` and before the provider's `resume_args`.
    pub(crate) fn continue_args(self) -> Vec<String> {
        self.conversations()
            .map_or_else(Vec::new, Conversations::continue_args)
    }

    /// The first of the person's `args` that chooses a conversation or a mode
    /// without a screen, which turns tracking off for the provider.
    pub(crate) fn untracking_arg(self, args: &[String]) -> Option<UntrackingArg> {
        self.conversations()
            .and_then(|conversations| conversations.untracking_arg(args))
    }

    /// The `resume_args` that are the person's plain "continue", besides the
    /// shipped value: anything else turns tracking off once.
    pub(crate) fn plain_continue_args(self) -> &'static [&'static [&'static str]] {
        self.conversations()
            .map_or(&[], Conversations::plain_continue)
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
        self.0.read_hook(input, env)
    }

    /// Whether the CLI waits for its hook's program to exit and its output to close, so the
    /// helper reports from its own process and becomes [`Self::command_to_become`].
    pub(crate) fn report_runs_apart(self) -> bool {
        self.0.report_runs_apart()
    }

    /// The person's own command the report helper becomes, with the same
    /// input, when [`Self::report_runs_apart`].
    pub(crate) fn command_to_become(self) -> Option<String> {
        self.0.command_to_become()
    }

    /// How dux words a reopen that ended before it opened, from the run's last
    /// lines.
    pub(crate) fn missing_wording(self, excerpt: &[String]) -> MissingWording {
        self.conversations()
            .map_or(&[][..], Conversations::missing_sentences)
            .iter()
            .find(|(text, _)| excerpt_says(excerpt, text))
            .map_or(MissingWording::DidNotOpen, |(_, wording)| *wording)
    }
}

/// The name of the notice that the CLI named `cli` starts without dux's own
/// options, said once per run.
pub(super) fn without_duxs_options_notice(cli: &str) -> String {
    format!("without_duxs_options:{cli}")
}

/// CLIs a test registers on its own thread, which [`KnownCli::by_name`] finds
/// after the list.
#[cfg(test)]
pub(crate) mod stand_ins {
    use std::cell::RefCell;

    use super::{Cli, KnownCli};

    thread_local! {
        static REGISTERED: RefCell<Vec<KnownCli>> = const { RefCell::new(Vec::new()) };
    }

    /// `cli`, registered on this thread.
    pub(super) fn register(cli: &'static dyn Cli) -> KnownCli {
        let known = KnownCli::new(cli);
        REGISTERED.with_borrow_mut(|registered| registered.push(known));
        known
    }

    /// The CLI registered on this thread under `name`.
    pub(super) fn by_name(name: &str) -> Option<KnownCli> {
        REGISTERED
            .with_borrow(|registered| registered.iter().copied().find(|cli| cli.as_str() == name))
    }
}

#[cfg(test)]
mod tests;
