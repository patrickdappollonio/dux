//! The agent CLIs whose command lines dux builds. Each answers dux's questions in its
//! own file, through the traits in [`interface`]; any other command runs as configured.

pub mod agy;
pub mod claude;
#[cfg(test)]
mod cli_answers_tests;
pub mod codex;
pub mod copilot;
pub mod grok;
mod interface;
pub mod opencode;
mod plugin_folder;

use std::fmt;

use crate::conversation::{
    ConversationId, LaunchPreparation, MissingWording, UntrackingArg, Version, excerpt_says, helper,
};
use interface::{Cli, Conversations};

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

    /// What this CLI answers: the one place that tells the known CLIs apart.
    fn cli(self) -> &'static dyn Cli {
        match self {
            Self::Claude => &claude::Claude,
            Self::Codex => &codex::Codex,
            Self::OpenCode => &opencode::OpenCode,
            Self::Copilot => &copilot::Copilot,
            Self::Grok => &grok::Grok,
            Self::Agy => &agy::Agy,
        }
    }

    /// How dux keeps this CLI's conversations, which every known CLI says.
    fn conversations(self) -> &'static dyn Conversations {
        self.cli()
            .conversations()
            .expect("every known CLI says how dux keeps its conversations")
    }

    /// The name a `cli` setting uses for this CLI, which is also its command's
    /// usual file name.
    pub fn as_str(self) -> &'static str {
        self.cli().name()
    }

    /// The CLI a `cli` setting names, matched exactly.
    pub fn parse(name: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|cli| cli.as_str() == name)
    }

    /// The CLI's own name, for a sentence.
    pub fn display_name(self) -> &'static str {
        self.cli().display_name()
    }

    /// The oldest version whose conversations dux tracks: the version each CLI's
    /// behaviour was tried on. An older one runs as an untracked command.
    pub fn first_tracked_version(self) -> Version {
        self.conversations().first_version()
    }

    /// The command-line options that keep this CLI from updating itself.
    /// The CLIs whose switch is a variable return none; see [`UPDATE_SWITCH_VARIABLES`].
    pub(crate) fn update_switch_args(self) -> &'static [&'static str] {
        self.cli().update_switch().args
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

impl KnownCli {
    /// Whether an agent that ran this CLI before dux kept ids continues its
    /// earlier conversation once.
    pub(crate) fn continues_from_before(self) -> bool {
        #[cfg(test)]
        if self == Self::Copilot && crate::conversation::test_hooks::COPILOT_CONTINUES.get() {
            return true;
        }
        self.conversations().agent_from_before().continues()
    }

    /// What a person types inside the CLI to pick one of its own earlier
    /// conversations, for a CLI whose agents from before start new.
    pub(crate) fn earlier_conversations_command(self) -> Option<&'static str> {
        self.conversations().agent_from_before().earlier_list()
    }

    /// A new conversation's id, in the shape this CLI takes; `None` for a CLI
    /// that chooses its own.
    pub(crate) fn new_conversation_id(self) -> Option<ConversationId> {
        self.conversations().new_id()
    }

    /// Whether every report of this CLI travels over the control socket, so
    /// that without one dux learns nothing of its conversations.
    pub(crate) fn reports_only_over_socket(self) -> bool {
        self.conversations().needs_control_socket()
    }

    /// Whether a reopen counts as opened only once a report names the conversation
    /// asked for, because this CLI opens a missing one without failing.
    pub(crate) fn first_report_confirms_reopen(self) -> bool {
        self.conversations()
            .missing_reopen()
            .first_report_confirms()
    }

    /// Whether a reopen that finds nothing makes this CLI open another conversation,
    /// which its first report names even after the person typed.
    pub(crate) fn missing_reopen_opens_another(self) -> bool {
        self.conversations().missing_reopen().opens_another()
    }

    /// dux's arguments for a new conversation, after the person's own.
    pub(crate) fn create_args(self, id: Option<&ConversationId>) -> Vec<String> {
        self.conversations().create_args(id)
    }

    /// dux's arguments to reopen `id`, after the person's own.
    pub(crate) fn reopen_args(self, id: &ConversationId) -> Vec<String> {
        self.conversations().reopen_args(id)
    }

    /// Whether the last lines of a new conversation's run say that `id`, the
    /// id dux chose, already has a conversation, which then opens by that id.
    pub(crate) fn chosen_id_taken(self, id: &ConversationId, excerpt: &[String]) -> bool {
        self.conversations().says_id_taken(id, excerpt)
    }

    /// Whether a launch with the person's `args` may start again without dux's own
    /// options after the CLI refuses them: none of `args` would meet that refusal, and
    /// this dux has not left them out already.
    pub(crate) fn may_leave_out_duxs_options(self, args: &[String]) -> bool {
        self.cli()
            .plugin_folder()
            .is_some_and(|folder| folder.may_leave_out(args))
    }

    /// Whether the last lines of a run say that the CLI refused to start with
    /// options of the kind dux adds.
    pub(crate) fn refused_duxs_options(self, excerpt: &[String]) -> bool {
        self.cli()
            .plugin_folder()
            .is_some_and(|folder| folder.refused(excerpt))
    }

    /// Leave dux's own options out of this CLI's launches while this dux runs; the
    /// first time, what the person is told.
    pub(crate) fn leave_out_duxs_options(self) -> Option<crate::prose::Prose> {
        self.cli()
            .plugin_folder()
            .and_then(plugin_folder::PluginFolder::leave_out)
    }

    /// Whether dux keeps this CLI's conversations only with its own options: Claude's
    /// hooks alone say what a tab shows, while Grok's list says it without them.
    pub(crate) fn tracked_only_with_duxs_options(self) -> bool {
        self.cli()
            .plugin_folder()
            .is_some_and(plugin_folder::PluginFolder::conversations_need_it)
    }

    /// Whether this dux leaves its own options out of this CLI's launches.
    pub(crate) fn duxs_options_left_out(self) -> bool {
        self.cli()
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
        self.cli().prepare_launch(request, launch_env)
    }

    /// For a CLI that keeps a list of its processes' open conversations, the
    /// follower of the list for this launch; building it touches no disk.
    pub(crate) fn follow_list(
        self,
        request: &crate::worker::AgentLaunchRequest,
    ) -> Option<grok::ListFollow> {
        self.cli().follow_list(request)
    }

    /// The arguments a person types after the command to open `id` outside dux.
    pub fn resume_command_args(self, id: &ConversationId) -> Vec<String> {
        self.conversations().resume_command_args(id)
    }

    /// dux's variables for a launch whose secret is `secret`, applied last.
    pub(crate) fn launch_variables(self, secret: &str) -> Vec<(String, String)> {
        self.cli().launch_variables(secret)
    }

    /// dux's arguments for continuing an agent's conversation from before once:
    /// after the person's `args` and before the provider's `resume_args`.
    pub(crate) fn continue_args(self) -> Vec<String> {
        self.conversations().continue_args()
    }

    /// The first of the person's `args` that chooses a conversation or a mode
    /// without a screen, which turns tracking off for the provider.
    pub(crate) fn untracking_arg(self, args: &[String]) -> Option<UntrackingArg> {
        self.conversations().untracking_arg(args)
    }

    /// The `resume_args` that are the person's plain "continue", besides the
    /// shipped value: anything else turns tracking off once.
    pub(crate) fn plain_continue_args(self) -> &'static [&'static [&'static str]] {
        self.conversations().plain_continue()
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
        self.cli().read_hook(input, env)
    }

    /// Whether the CLI waits for its hook's program to exit and its output to close, so the
    /// helper reports from its own process and becomes [`Self::command_to_become`].
    pub(crate) fn report_runs_apart(self) -> bool {
        self.cli().report_runs_apart()
    }

    /// The person's own command the report helper becomes, with the same
    /// input, when [`Self::report_runs_apart`].
    pub(crate) fn command_to_become(self) -> Option<String> {
        self.cli().command_to_become()
    }

    /// How dux words a reopen that ended before it opened, from the run's last
    /// lines.
    pub(crate) fn missing_wording(self, excerpt: &[String]) -> MissingWording {
        self.conversations()
            .missing_sentences()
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
