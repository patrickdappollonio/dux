//! What dux asks a CLI it knows. Each CLI answers in its own file, by
//! implementing [`Cli`], and [`Conversations`] when dux keeps its conversations.

use serde_json::Value;

use super::grok::ListFollow;
use super::plugin_folder::PluginFolder;
use crate::conversation::helper::{HelperAnswer, HelperEnv};
use crate::conversation::{
    ConversationId, LaunchPreparation, MissingWording, UntrackingArg, Version,
};
use crate::worker::AgentLaunchRequest;

/// One CLI dux knows: what dux does differently for it than for any other command.
/// Only the two names are required. Every default but [`Self::launch_variables`],
/// which only a launch whose conversations dux keeps asks for, is what dux does for
/// a command it does not know.
pub(super) trait Cli: std::fmt::Debug + Sync {
    /// The word for it in a `cli` setting, in the database and in its reports; also
    /// its command's usual file name.
    fn name(&self) -> &'static str;

    /// Its own name, for a sentence.
    fn display_name(&self) -> &'static str;

    /// What keeps it from updating itself inside dux; by default nothing.
    fn update_switch(&self) -> UpdateSwitch {
        UpdateSwitch::default()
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

    /// The follower of the list of open conversations it keeps, for one launch;
    /// building it touches no disk. By default it keeps no list.
    fn follow_list(&self, _request: &AgentLaunchRequest) -> Option<ListFollow> {
        None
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

/// What keeps a CLI from updating itself inside dux.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(super) struct UpdateSwitch {
    /// The options on its command line, for its launches and its version check.
    pub(super) args: &'static [&'static str],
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
