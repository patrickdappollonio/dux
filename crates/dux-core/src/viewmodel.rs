//! Serializable projection of `Engine` state for web clients. Selection, focus
//! and scroll position are client-side state and stay out; the view is one-way
//! `core -> client` and never deserializes.

use serde::Serialize;

use std::collections::BTreeMap;

use crate::config_effective::effective_new_agent_request_timeout_seconds;
use crate::engine::Engine;
use crate::ids::{SessionIdRef, TabIdRef};
use crate::model::{AgentSession, Project, ProjectBranchStatus, ProviderKind};
use crate::worker::{ResourceKind, ResourceStats};

/// The projects/sessions/sidebar spine a web client reads via
/// `GET /api/v1/workspace` and receives as a push on `/ws/events`; changed files
/// ride their own per-session read.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct SpineView {
    /// Every project in the workspace.
    pub projects: Vec<ProjectView>,
    /// Every agent session in the workspace.
    pub sessions: Vec<SessionView>,
    /// Every companion terminal in manual `sort_order`. Each carries a tagged
    /// [`TerminalOwnerView`] so clients handle owner kinds exhaustively. A
    /// terminal a person closed is not here but in [`Self::closing_terminals`].
    pub terminals: Vec<TerminalView>,
    /// Every terminal a person closed whose shell has not exited yet, in the
    /// same base order as [`Self::terminals`]. Absent when there is none.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub closing_terminals: Vec<ClosingTerminalView>,
    /// Core-computed sidebar grouping (projects + sessions, with orphaned
    /// sessions surfaced) so both surfaces render an identical tree without
    /// re-deriving grouping at the interface.
    pub sidebar: crate::sidebar::SidebarModel,
}

/// The build-/config-static snapshot a web client fetches once via
/// `GET /api/v1/bootstrap` and refetches on `config.changed`.
#[derive(Debug, Clone, PartialEq, Serialize)]
#[expect(
    clippy::struct_excessive_bools,
    reason = "independent settings and facts sent to the web client as JSON booleans"
)]
pub struct BootstrapView {
    /// Configured provider command names, sorted, for a per-project
    /// default-provider picker.
    pub available_providers: Vec<String>,
    /// The sentence that warns a provider's command is not installed or was not
    /// detected, by provider name; a provider whose command was found, or has
    /// not been looked for yet, is absent.
    pub provider_warnings: BTreeMap<String, crate::prose::Prose>,
    /// The quiet note for a provider whose CLI is older than the first version
    /// dux keeps each tab's conversation for, by provider name; no warning.
    pub provider_notes: BTreeMap<String, crate::prose::Prose>,
    /// How a dropped file's path is formed for each configured provider, keyed by
    /// block name: the browser's fallback for a pane with no live process. A name
    /// absent here means `bare`; a live tab's own form rides [`AgentTabView::drop_paste`].
    pub provider_drop_paste: BTreeMap<String, DropPasteView>,
    /// Text macros from `[macros]`, in config order, for the quick-picker and the
    /// macro editor; a `config.changed` reload rebuilds them.
    pub macros: Vec<MacroView>,
    /// The version of `macros` ([`crate::wire::macros_version`]), sent back on a
    /// whole-list save so a list changed since is refused, not overwritten.
    pub macros_version: String,
    /// Web-surface welcome-screen tips, from the shared `dux_core::welcome` list.
    pub welcome_tips: Vec<String>,
    /// Mirrors the binary's display version ('vX.Y.Z' or 'development'); the web shows it in the sidebar brand block.
    pub dux_version: String,
    /// Mirrors `defaults.enable_randomized_pet_name_by_default`, which pre-checks
    /// the web's "Use randomized pet name" box.
    pub randomize_agent_names_by_default: bool,
    /// Mirrors `defaults.copy_uncommitted_changes_by_default`, seeding the create
    /// dialog's "Copy uncommitted changes" checkbox.
    pub copy_uncommitted_changes_by_default: bool,
    /// Whether the new-agent-from-PR flow is available: GitHub integration on and
    /// `gh` installed and authenticated.
    pub gh_available: bool,
    /// Mirrors the raw `config.ui.github_integration` flag, so the web can tell the
    /// user's preference from whether `gh` is currently reachable.
    pub github_integration: bool,
    /// The hosts an address typed into the clone dialog is read as GitHub's on, so
    /// the browser suggests the folder the clone will use.
    pub github_hosts: crate::gh::GithubHosts,
    /// Mirrors `config.ui.copy_on_select`: whether selecting text in the web
    /// terminal auto-copies it.
    pub copy_on_select: bool,
    /// Mirrors `config.ui.terminal_font_family`: a font on the viewing device,
    /// placed ahead of dux's bundled terminal font stack.
    pub terminal_font_family: String,
    /// Mirrors `config.ui.terminal_font_size`, normalized so the browser never
    /// receives an out-of-range value.
    pub terminal_font_size: u16,
    /// Mirrors `config.ui.compose_bar`, normalized to `"auto"`, `"always"` or
    /// `"never"`: when the web's touch terminal shows the compose bar and redirects
    /// a terminal tap into it.
    pub compose_bar: String,
    /// Mirrors `config.ui.mobile_accessory_bar`: whether the web's mobile terminal
    /// screens show the accessory key bar.
    pub mobile_accessory_bar: bool,
    /// Mirrors `config.ui.upload_write_gitignore`: whether the agent upload
    /// directory keeps a `.gitignore` holding `*`, so a dropped file stays
    /// invisible to git.
    pub upload_write_gitignore: bool,
    /// Mirrors `config.ui.upload_pasted_text_chars`, normalized here as at load:
    /// how many characters a pasted text may run to before the web saves it as a
    /// file and pastes the path; `0` switches it off.
    pub upload_pasted_text_chars: usize,
    /// Mirrors `config.ui.auto_reopen_agents`, the global startup auto-reopen
    /// switch; a project or an agent can only opt out of it.
    pub auto_reopen_agents: bool,
    /// Mirrors `config.ui.attention_grace_seconds`: how long the attention
    /// indicators stay up after the browser tab returns to the foreground.
    pub attention_grace_seconds: u64,
    /// Mirrors `config.ui.hint_toast_limit`: how many times in all each hint
    /// toast shows; `0` never.
    pub hint_toast_limit: u32,
    /// Mirrors `config.capabilities.web_notifications`: bridge notification
    /// sequences to a browser Notification; older servers omit it, treated as true.
    pub web_notifications: bool,
    /// Mirrors `config.capabilities.hyperlinks`: render OSC 8 links clickable
    /// (http/https only); older servers omit it, treated as true.
    pub hyperlinks: bool,
    /// The normalized `config.capabilities.clipboard_passthrough` mode
    /// (`"focused"`, `"always"` or `"off"`), with the `passthrough` master switch
    /// resolved in; older servers omit it, so the web falls back to `"focused"`.
    pub clipboard_passthrough: String,
    /// Mirrors `config.ui.pr_banner_position` (`"top"` or `"bottom"`); mobile
    /// ignores it and always renders the banner on top.
    pub pr_banner_position: String,
    /// Mirrors `config.ui.hide_finished_pull_requests`, shown in the PR bar's menu
    /// and in Preferences.
    pub hide_finished_pull_requests: bool,
    /// Mirrors `config.ui.agent_sort`, which the flat agent list initializes its
    /// sort control from; a missing value reads as `"active"`.
    pub agent_sort: String,
    /// Mirrors `config.ui.agent_scrollback_lines`, sizing each xterm.js
    /// scrollback to the history a reconnect repaint replays.
    pub agent_scrollback_lines: usize,
    /// Mirrors `config.ui.show_changes_pane`; older servers omit it, so a missing
    /// value reads as `true`.
    pub show_changes_pane: bool,
    /// Global environment variables from `[env]`, applied to every spawned
    /// provider and terminal.
    pub global_env: std::collections::BTreeMap<String, String>,
    /// The version of `global_env`, echoed back on a save so a stale list is
    /// refused.
    pub global_env_version: String,
    /// Mirrors `config.ui.status_clear_seconds`: the web's toast auto-dismiss
    /// delay, with warnings and errors graded to multiples of it; `0` disables
    /// auto-clear.
    pub status_clear_seconds: u16,
    /// Mirrors the top-level `shutdown_timeout_seconds`, clamped like every
    /// shutdown path: the grace a per-agent detach gets, which its confirmation
    /// quotes.
    pub shutdown_timeout_seconds: u64,
    /// Mirrors `config.server.title`: the operator's display name, shown as the
    /// browser tab title and the brand wordmark; empty reads as `"dux"`.
    pub title: String,
    /// Mirrors `config.server.favicon`: empty is the full-colour duck, a curated
    /// tint recolours it; an unrecognized value reads as the default.
    pub favicon: String,
    /// The per-agent tab cap from `config.ui.agent_tabs_max`, the session-slot tab
    /// included; the server re-enforces it on create.
    pub agent_tabs_max: u16,
    /// Mirrors `config.ui.always_show_tab_strip`: render the tab strips even when a
    /// session has only one tab.
    pub always_show_tab_strip: bool,
    /// Mirrors `config.ui.tab_reaches_agent`; projected for the Preferences dialog
    /// only, since the web's own Tab does not reach the agent.
    pub tab_reaches_agent: bool,
    /// Mirrors `config.ui.nerd_font_icons`; projected for the Preferences dialog
    /// only, since the web draws its own icons.
    pub nerd_font_icons: bool,
    /// Mirrors `config.ui.extended_keys` (`"auto"`, `"on"` or `"off"`), normalized;
    /// projected for the Preferences dialog only.
    pub extended_keys: String,
    /// Mirrors `config.ui.attention_indicator`: whether an attention cue is shown
    /// at all when an agent asks for attention.
    pub attention_indicator: bool,
    /// Mirrors `config.ui.attention_on_bell`: treat a plain terminal bell as an
    /// attention request too; no effect when `attention_indicator` is off.
    pub attention_on_bell: bool,
    /// Mirrors `config.defaults.provider`: the global default for new agents,
    /// distinct from the effective per-project `default_provider`.
    pub(crate) global_default_provider: String,
    /// Version token for the provider list and default provider ([`crate::wire::providers_version`]).
    pub providers_version: String,
    /// The first-run welcome screen's content; distinct from `welcome_tips`, the
    /// rotating idle-pane tip list, and projected unconditionally.
    pub welcome_screen: WelcomeScreenView,
    /// The website URL the welcome screen's secondary button goes to, projected so
    /// the surfaces cannot disagree about a dux URL.
    pub website_url: String,
    /// The first-load screen this launch should show, or `None`. Not engine state:
    /// the web server computes it once and injects it per request. The version is
    /// stamped as seen on dismissal, never when the plan is computed.
    pub pending_first_load: Option<PendingFirstLoadView>,
    /// Mirrors `config.ui.disable_automated_welcome_screen`: suppresses only the
    /// automatic first-run welcome.
    pub disable_automated_welcome_screen: bool,
    /// Mirrors `config.ui.disable_release_notes`: suppresses only the automatic
    /// what's-new screen after a version change.
    pub disable_release_notes: bool,
    /// Mirrors `config.server.file_drop_max_bytes`, the per-file size cap where `0`
    /// switches the feature off. An absent value means off, so an older server never
    /// advertises a drop target it cannot serve.
    pub file_drop_max_bytes: usize,
    /// Mirrors `config.server.replay_wait_seconds` in seconds of visible time: how
    /// long a pane waits for its screen before offering Reconnect.
    pub replay_wait_seconds: u32,
    /// Mirrors `config.server.reconnect_backoff_cap_seconds`: the longest gap
    /// between two automatic reconnect attempts.
    pub reconnect_backoff_cap_seconds: u32,
    /// Mirrors `config.server.reconnect_attempts`: how many consecutive attempts
    /// the browser makes, where `0` means never give up.
    pub reconnect_attempts: u32,
    /// Mirrors `config.server.reconnect_attempt_timeout_seconds`: how long one
    /// attempt may sit unopened before it counts as failed.
    pub reconnect_attempt_timeout_seconds: u32,
    /// Mirrors `config.server.changes_request_timeout_seconds`: how long the
    /// Changes pane waits for one changed-files request.
    pub changes_request_timeout_seconds: u32,
    /// Mirrors `config.server.new_agent_request_timeout_seconds`: how long the New
    /// agent form waits for the server's first answer.
    pub new_agent_request_timeout_seconds: u32,
    /// Mirrors `config.server.heartbeat_seconds`: how often a visible page checks
    /// that its terminal connection is alive.
    pub heartbeat_seconds: u32,
    /// Mirrors `config.server.heartbeat_deadline_seconds` in seconds of visible
    /// time: how long the page waits for that answer before a plain reconnect.
    pub heartbeat_deadline_seconds: u32,
    /// Mirrors `config.server.tailscale` as `"auto"`, `"yes"` or `"no"`; an
    /// unrecognized value projects as `"auto"`.
    pub tailscale_mode: String,
    /// Whether the run was started with `--no-tailscale`, which outranks the saved
    /// mode. Not engine state: the web server injects it per request.
    pub tailscale_forced_no: bool,
}

/// Normalized settings of one configured provider for `GET /api/v1/providers`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, serde::Deserialize)]
pub struct ProviderSettingsView {
    /// Program dux runs for this provider.
    pub command: String,
    /// Arguments passed on every interactive launch.
    pub args: Vec<String>,
    /// Extra arguments appended when resuming a previous conversation; empty disables resume.
    pub resume_args: Vec<String>,
    /// Milliseconds a resumed launch may show no output before retrying fresh; `0` disables timeout.
    pub resume_wait_timeout_ms: u64,
    /// Install hint shown when the command is missing from PATH.
    pub install_hint: Option<String>,
    /// Scroll forwarding: `true` always, `false` decides from what the program does.
    pub forward_scroll: crate::config::ScrollForwarding,
    /// Web file-drop path format: `bare`, `single_quoted`, `double_quoted`, or `backslash_escaped`.
    pub web_dragdrop_paste: String,
    /// The known CLI a wrapper runs; `None` lets the command's name decide.
    #[serde(default)]
    pub cli: Option<String>,
    /// Whether each tab of a known CLI keeps its own conversation.
    #[serde(default = "crate::config::default_true")]
    pub track_conversations: bool,
    /// Whether dux shows the status the CLI reports for each tab.
    #[serde(default = "crate::config::default_true")]
    pub track_status: bool,
    /// For a CLI that asks to approve it: whether dux passes its conversation hook.
    #[serde(default = "crate::config::default_true")]
    pub approval_hook: bool,
}

impl ProviderSettingsView {
    /// Build a normalized display view from a provider's config block.
    pub fn from_config(cfg: &crate::config::ProviderCommandConfig) -> Self {
        let normalized = cfg.normalized_for_display();
        Self {
            command: normalized.command,
            args: normalized.args,
            resume_args: normalized.resume_args.unwrap_or_default(),
            resume_wait_timeout_ms: normalized.resume_wait_timeout_ms.unwrap_or(0),
            install_hint: normalized.install_hint,
            forward_scroll: normalized.forward_scroll,
            web_dragdrop_paste: normalized
                .web_dragdrop_paste
                .unwrap_or_else(|| crate::config::WebDragDropPaste::Bare.as_str().to_string()),
            cli: normalized.cli,
            track_conversations: cfg.tracks_conversations(),
            track_status: cfg.tracks_status(),
            approval_hook: cfg.approves_hook(),
        }
    }
}

impl From<&ProviderSettingsView> for crate::wire::WireProviderSettings {
    /// The settings a whole-set save sends for a provider it leaves as listed.
    fn from(view: &ProviderSettingsView) -> Self {
        Self {
            command: view.command.clone(),
            args: view.args.clone(),
            resume_args: view.resume_args.clone(),
            resume_wait_timeout_ms: view.resume_wait_timeout_ms,
            install_hint: view.install_hint.clone(),
            forward_scroll: view.forward_scroll,
            web_dragdrop_paste: Some(view.web_dragdrop_paste.clone()),
            cli: view.cli.clone(),
            track_conversations: view.track_conversations,
            track_status: view.track_status,
            approval_hook: view.approval_hook,
        }
    }
}

/// One project whose explicit default provider names a provider.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, serde::Deserialize)]
pub struct ProviderProjectUseView {
    /// Project id.
    pub id: String,
    /// Project display name.
    pub name: String,
}

/// One agent whose configured provider (its first tab) names a provider.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, serde::Deserialize)]
pub struct ProviderAgentUseView {
    /// Session id.
    pub id: String,
    /// Agent display name.
    pub name: String,
    /// Whether the agent's first tab currently has a live or launching process.
    pub running: bool,
}

/// One extra tab whose configured provider names a provider.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, serde::Deserialize)]
pub struct ProviderTabUseView {
    /// Tab id.
    pub id: String,
    /// Owning agent session id.
    pub session_id: String,
    /// Owning agent display name.
    pub agent_name: String,
    /// Whether this tab currently has a live or launching process.
    pub running: bool,
}

/// Everything in the running dux that currently names a provider.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, serde::Deserialize)]
pub struct ProviderUsageView {
    /// True when the effective global default provider names this provider.
    pub is_default: bool,
    /// Projects whose explicit `default_provider` names this provider.
    pub projects: Vec<ProviderProjectUseView>,
    /// Agents whose configured provider names this provider.
    pub agents: Vec<ProviderAgentUseView>,
    /// Extra tabs whose configured provider names this provider.
    pub tabs: Vec<ProviderTabUseView>,
}

/// One configured provider as returned by `GET /api/v1/providers`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, serde::Deserialize)]
pub struct ProviderEntryView {
    /// Provider name (the `<name>` in `[providers.<name>]`).
    pub name: String,
    /// True for dux's built-in providers; false for user-added providers.
    pub built_in: bool,
    /// Active normalized settings in the running dux.
    pub settings: ProviderSettingsView,
    /// Shipped defaults for a built-in provider; `None` for user-added providers.
    pub shipped: Option<ProviderSettingsView>,
    /// Current references to this provider across the running engine.
    pub usage: ProviderUsageView,
}

/// Complete providers snapshot returned by `GET /api/v1/providers`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, serde::Deserialize)]
pub struct ProvidersView {
    /// Effective global default provider for new agents.
    pub default_provider: String,
    /// Version token to echo back on `PUT /api/v1/providers`.
    pub version: String,
    /// Configured providers in config order.
    pub providers: Vec<ProviderEntryView>,
    /// Every CLI dux knows, in dux's order.
    pub clis: Vec<KnownCliView>,
}

/// One CLI dux knows, as a provider's `cli` setting names it.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, serde::Deserialize)]
pub struct KnownCliView {
    /// The word a `cli` setting names it by.
    pub name: String,
    /// Its own name, for a sentence.
    pub display_name: String,
    /// Whether it asks once to approve dux's hook, which gives its provider the
    /// `approval_hook` setting.
    pub hook_needs_approval: bool,
}

/// One getting-started step projected from `dux_core::welcome_screen::WelcomeStep`,
/// whose number the client reads as-is rather than deriving from the index.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct WelcomeStepView {
    /// The step's position in the sequence, from 1.
    pub number: u8,
    /// The step's title.
    pub title: String,
    /// What the step asks the user to do.
    pub detail: String,
}

/// The first-run welcome screen's content, as plain prose and titles: the
/// client renders text and never Markdown.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct WelcomeScreenView {
    /// The line under the welcome screen's title.
    pub tagline: String,
    /// The screen's introductory paragraphs.
    pub paragraphs: Vec<String>,
    /// The numbered getting-started steps.
    pub steps: Vec<WelcomeStepView>,
}

impl WelcomeScreenView {
    /// Project the welcome content core built for this machine.
    pub fn from_core(screen: crate::welcome_screen::WelcomeScreen) -> Self {
        Self {
            tagline: screen.tagline.to_string(),
            paragraphs: screen.paragraphs,
            steps: screen
                .steps
                .iter()
                .map(|s| WelcomeStepView {
                    number: s.number,
                    title: s.title.to_string(),
                    detail: s.detail.to_string(),
                })
                .collect(),
        }
    }
}

/// The pending first-load screen: which one, plus the release notes when it is
/// the what's-new one. Carries only what is specific to this launch.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct PendingFirstLoadView {
    /// `"welcome"` or `"whats_new"`: a string, not a bool, so a third screen can be
    /// added without reshaping the wire.
    pub screen: String,
    /// The release notes for the running version; `Some` exactly when the screen is
    /// `"whats_new"`, since that screen is never shown without notes.
    pub notes: Option<crate::release_notes::ReleaseNotes>,
}

impl PendingFirstLoadView {
    /// The wire name for [`crate::first_load::FirstLoad::Welcome`].
    pub const WELCOME: &'static str = "welcome";
    /// The wire name for [`crate::first_load::FirstLoad::WhatsNew`].
    pub(crate) const WHATS_NEW: &'static str = "whats_new";

    /// The first-run welcome screen, with no release notes.
    pub fn welcome() -> Self {
        Self {
            screen: Self::WELCOME.to_string(),
            notes: None,
        }
    }

    /// The what's-new screen for the running version, carrying its release notes.
    pub fn whats_new(notes: crate::release_notes::ReleaseNotes) -> Self {
        Self {
            screen: Self::WHATS_NEW.to_string(),
            notes: Some(notes),
        }
    }
}

/// A single text macro projected from `dux_core::config::MacroEntry`, in config
/// `IndexMap` order within [`BootstrapView::macros`].
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct MacroView {
    /// The macro's name (its `[macros]` key).
    pub name: String,
    /// The macro's expansion text (may be multi-line).
    pub text: String,
    /// "agent" | "terminal" | "both", matching the config serde casing for
    /// `MacroSurface`.
    pub surface: String,
}

/// A project projected for web clients.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct ProjectView {
    /// The project's unique id.
    pub id: String,
    /// The display name.
    pub name: String,
    /// The repository's path on the server.
    pub path: String,
    /// The provider new agents in this project use: the explicit override, else the global default.
    pub default_provider: String,
    /// Explicit per-project provider override (None = inherits the global default).
    pub explicit_default_provider: Option<String>,
    /// Whether the project's agents come back at startup, or `None` to follow the global setting.
    pub auto_reopen_agents: Option<bool>,
    /// The command run in each new agent worktree before the provider launches.
    pub startup_command: Option<String>,
    /// Variables passed to the project's agent and terminal PTYs, over the global ones.
    pub env: std::collections::BTreeMap<String, String>,
    /// The branch the project's source checkout is on.
    pub current_branch: String,
    /// "leading" | "`not_leading`" | "unknown"
    pub branch_status: String,
    /// Whether the project's path is gone from disk.
    pub path_missing: bool,
    /// The project's configured leading branch, `None` until it has been detected
    /// (a missing checkout never has).
    pub leading_branch: Option<String>,
    /// When the project was first added, RFC 3339, empty when no store row exists
    /// yet.
    pub created_at: String,
    /// A digest of the whole question a delete of the project asks git, as
    /// [`crate::branch_history::ProjectDeleteQuestion::digest`] makes it; empty
    /// in a view made from the project alone. A client asks again what a
    /// delete of the project would lose when this changes.
    pub delete_question: String,
}

/// The serialized workspace of an agent: a tagged union mirroring
/// [`crate::model::AgentWorkspace`], so the client switches on the tag instead
/// of inferring a kind from an empty string; git fields live only in `Managed`.
#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum AgentWorkspaceView {
    /// A working copy dux created and owns, inside a project.
    Managed {
        /// The project the working copy belongs to.
        project_id: String,
        /// The branch the working copy is on now.
        branch_name: String,
        /// The branch this agent was created on, immutable; when it differs from
        /// `branch_name` the current branch has drifted.
        initial_branch: String,
        /// Where the branch came from ("created" | "attached" | "adopted" | "unknown"),
        /// which decides whether deleting the agent may delete it.
        branch_provenance: String,
        /// The branch this agent was forked from (its fork point / leading
        /// branch).
        source_branch: String,
        /// The working copy's path on the server.
        worktree_path: String,
        /// The path shortened against the server's home directory; computed here
        /// because the browser may not be on the server's machine.
        worktree_label: String,
        /// Whether that directory is gone from disk; the changes panel and the row
        /// both turn on it.
        worktree_missing: bool,
        /// Whether a look found a folder at its path that dux cannot confirm it made, so
        /// nothing dux does reaches it; the changes panel turns on it as on a gone one.
        worktree_replaced: bool,
        /// The sentence explaining why the changes region is quiet, when it is.
        /// Empty while the working copy is there.
        quiet_reason: String,
        /// Whether the working copy has no branch checked out (a detached checkout, a
        /// rebase, a bisect); `branch_name` then still names the last branch.
        no_branch_checked_out: bool,
        /// Whether this agent's provider resumes its prior conversation here; the
        /// recreate confirmation promises exactly this.
        conversation_resumes: bool,
        /// What the recreate confirmation says about the running tabs; `None` while the
        /// working copy is there.
        recreate: Option<RecreateView>,
        /// Why no recreate is offered for a working copy that is gone, said in place of the
        /// line that offers it: a look found a folder at its path dux cannot confirm it made. `None`
        /// otherwise.
        recreate_refused: Option<String>,
    },
    /// A standalone agent's folder: one the user chose, or one dux created.
    Folder {
        /// The folder on the server's filesystem.
        folder_path: String,
        /// Whether dux created the folder, which is what lets the delete
        /// dialog offer to delete it with the agent.
        created_by_dux: bool,
        /// The same folder shortened against the server's home directory, for
        /// display, because the browser may not be on the server's machine.
        folder_label: String,
        /// The live repository verdict for the folder: "`working_repo`",
        /// "`inside_repo_rooted_elsewhere`", "`no_repo`", "indeterminate" or
        /// "unprobed", decided on the server so both surfaces show the same answer.
        repo_status: String,
        /// The sentence explaining why the changes region is quiet, carried so both
        /// surfaces say the same thing.
        quiet_reason: String,
    },
    /// A project's git worktree that the person made, which dux never removes,
    /// nor its branch.
    External {
        /// The project the worktree belongs to.
        project_id: String,
        /// The branch the worktree is on now.
        branch_name: String,
        /// The branch the worktree was on when the agent was created.
        initial_branch: String,
        /// The branch the project's agents start from.
        source_branch: String,
        /// The worktree's path on the server.
        worktree_path: String,
        /// The path shortened against the server's home directory.
        worktree_label: String,
        /// The live repository verdict for the worktree, spelled as for a folder.
        repo_status: String,
        /// The sentence explaining why the changes region is quiet, when it is.
        /// Empty while the worktree is one of its project's repository.
        quiet_reason: String,
        /// Whether the worktree has no branch checked out; `branch_name` then
        /// still names the last branch.
        no_branch_checked_out: bool,
    },
}

/// The recreate confirmation's view of an agent whose working copy is gone.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct RecreateView {
    /// The running tabs sorted by what each does once the copy is back, or the slot
    /// tab alone when none is running.
    pub running: crate::working_copy::RunningTabs,
    /// The providers of the running tabs the confirmation offers to restart,
    /// one per tab in strip order. Empty means the dialog has no checkbox.
    pub restart_offer: Vec<String>,
}

use crate::working_copy::ConversationResume;

impl AgentWorkspaceView {
    /// Project the model workspace, folding in the folder repository verdict, which
    /// the model does not carry because a probe refreshes it.
    pub(crate) fn from_workspace(
        workspace: &crate::model::AgentWorkspace,
        repo_status: crate::git::FolderRepoStatus,
        conversation: ConversationResume,
        recreate: Option<RecreateView>,
        checkout: crate::worker::BranchCheckout,
        recreate_refused: Option<String>,
        replaced: Option<String>,
    ) -> Self {
        match workspace {
            crate::model::AgentWorkspace::Managed(managed) => {
                let worktree = std::path::Path::new(&managed.worktree_path);
                Self::Managed {
                    project_id: managed.project_id.clone(),
                    branch_name: managed.branch_name.clone(),
                    initial_branch: managed.initial_branch.clone(),
                    branch_provenance: managed.branch_provenance.as_str().to_string(),
                    source_branch: managed.source_branch.clone(),
                    worktree_path: managed.worktree_path.clone(),
                    worktree_label: crate::home_path::shorten_home(worktree),
                    worktree_missing: repo_status == crate::git::FolderRepoStatus::Missing,
                    worktree_replaced: replaced.is_some(),
                    quiet_reason: replaced.unwrap_or_else(|| {
                        crate::working_copy::quiet_reason(
                            repo_status,
                            worktree,
                            crate::model::AgentWorkspaceKind::Managed,
                        )
                        .unwrap_or_default()
                    }),
                    no_branch_checked_out: checkout == crate::worker::BranchCheckout::NoBranch,
                    conversation_resumes: conversation == ConversationResume::Resumes,
                    recreate,
                    recreate_refused: recreate_refused
                        .filter(|_| repo_status == crate::git::FolderRepoStatus::Missing),
                }
            }
            crate::model::AgentWorkspace::Folder(folder) => Self::Folder {
                folder_path: folder.folder_path.clone(),
                created_by_dux: workspace.folder_created_by_dux(),
                folder_label: crate::home_path::shorten_home(std::path::Path::new(
                    &folder.folder_path,
                )),
                repo_status: folder_repo_status_wire(repo_status).to_string(),
                quiet_reason: crate::working_copy::quiet_reason(
                    repo_status,
                    std::path::Path::new(&folder.folder_path),
                    crate::model::AgentWorkspaceKind::Folder,
                )
                .unwrap_or_else(|| repo_status.quiet_reason().to_string()),
            },
            crate::model::AgentWorkspace::External(external) => {
                let worktree = std::path::Path::new(&external.worktree_path);
                Self::External {
                    project_id: external.project_id.clone(),
                    branch_name: external.branch_name.clone(),
                    initial_branch: external.initial_branch.clone(),
                    source_branch: external.source_branch.clone(),
                    worktree_path: external.worktree_path.clone(),
                    worktree_label: crate::home_path::shorten_home(worktree),
                    repo_status: folder_repo_status_wire(repo_status).to_string(),
                    quiet_reason: crate::working_copy::external_worktree_quiet_prose(
                        worktree,
                        external.project_path.as_deref().map(std::path::Path::new),
                        repo_status,
                    )
                    .map_or_default(|prose| prose.plain()),
                    no_branch_checked_out: checkout == crate::worker::BranchCheckout::NoBranch,
                }
            }
        }
    }
}

/// The wire spelling of a [`crate::git::FolderRepoStatus`], kept here because the
/// wire vocabulary lives with the projections.
fn folder_repo_status_wire(status: crate::git::FolderRepoStatus) -> &'static str {
    match status {
        crate::git::FolderRepoStatus::WorkingRepo => "working_repo",
        crate::git::FolderRepoStatus::InsideRepoRootedElsewhere => "inside_repo_rooted_elsewhere",
        crate::git::FolderRepoStatus::NoRepo => "no_repo",
        crate::git::FolderRepoStatus::Indeterminate => "indeterminate",
        crate::git::FolderRepoStatus::Unprobed => "unprobed",
        crate::git::FolderRepoStatus::Missing => "missing",
    }
}

/// An agent session projected for web clients.
#[derive(Debug, Clone, PartialEq, Serialize)]
#[expect(
    clippy::struct_excessive_bools,
    reason = "independent facts about an agent sent to the web client as JSON booleans"
)]
pub struct SessionView {
    /// The session's unique id.
    pub id: String,
    /// The display name the user gave the agent, if any.
    pub title: Option<String>,
    /// The provider the session-slot tab runs.
    pub provider: String,
    /// Where this agent lives and what dux may do there. See
    /// [`AgentWorkspaceView`].
    pub workspace: AgentWorkspaceView,
    /// "active" | "detached" | "exited"
    pub status: String,
    /// Whether startup auto-reopen is allowed for this agent.
    pub auto_reopen_enabled: bool,
    /// The pull request the agent shows: the first of [`Self::prs`].
    pub pr: Option<PrView>,
    /// Every pull request the agent shows, in its order.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub prs: Vec<PrView>,
    /// The pull requests the user hid, in automatic order.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub prs_hidden: Vec<PrView>,
    /// The agent's own repository, once its checkout's `origin` or a
    /// pull-request lookup has been read; the list's search matches it.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub own_repository: Option<RepositoryView>,
    /// The open or draft pull request that would keep the branch's old name
    /// if the agent's branch were renamed, as the rename dialog warns about.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub rename_warning_pr: Option<u64>,
    /// How the pull requests are ordered: "automatic" | "manual".
    pub pr_sort: &'static str,
    /// Moves whenever the agent's pull requests, their preferences or its
    /// branch list change, so a client re-reads what it derived from them.
    pub pr_revision: u64,
    /// The id of this agent's session-slot tab, its first tab. Every slot-ness
    /// decision in the web client reads this field rather than comparing a tab id
    /// with the session id.
    pub slot_tab_id: String,
    /// Whether this agent has a live provider process to shut down, which gates the
    /// browser's "Detach agent…" entry. It is not `status == "active"`: a tab whose
    /// launch has no PTY yet has no process to ask anything of.
    pub detachable: bool,
    /// Provider tabs in strip order, the slot tab wherever the user left it. Always
    /// non-empty; the client shows a strip only with two or more. A tab a person
    /// closed is not here but in [`Self::closing_tabs`].
    pub tabs: Vec<AgentTabView>,
    /// The agent's tabs a person closed whose program has not exited yet, in
    /// strip order. Absent when there is none.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub closing_tabs: Vec<ClosingTabView>,
    /// Whether the session's PTY has emitted any output yet. The web UI shows a
    /// readiness spinner until this is true.
    pub has_output: bool,
    /// Whether the agent is streaming output right now (PTY data within
    /// [`crate::engine::AGENT_STREAMING_WINDOW`]). A hysteresis boolean, so it stays
    /// true for the whole window after the latest byte.
    pub working: bool,
    /// Whether the user is typing into any of this agent's tabs, which is
    /// deliberately disjoint from `working`: that excludes typing.
    pub typing: bool,
    /// Whether any of this agent's tabs needs attention the user has not looked at;
    /// rolled up any-tab like `working`.
    pub needs_attention: bool,
    /// Whether the last turn of any of this agent's tabs failed, and its CLI has
    /// reported nothing else since.
    pub turn_failed: bool,
    /// Whether such a failure is one nobody has looked at yet.
    pub turn_failed_unseen: bool,
    /// Session creation time, RFC 3339, so both surfaces can compute the same
    /// "recently created" order.
    pub created_at: String,
    /// Session last-update time as an RFC 3339 / ISO 8601 string. Mirror of
    /// `created_at`; backs the shared "recently updated" display sort.
    pub updated_at: String,
    /// The tab id the user last focused, or `None` (or a vanished tab) for "no
    /// memory", which callers resolve to the session-slot tab. See
    /// `crates/dux-web/web/src/lib/agentTabs.ts`'s `resolveFocusedTab`.
    pub last_focused_tab: Option<String>,
}

/// The serialized owner of a terminal: a tagged union mirroring
/// [`crate::model::TerminalOwner`], so the client switches on the tag instead of
/// inferring ownership from which collection it arrived in.
#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum TerminalOwnerView {
    /// A companion terminal spawned in an agent's worktree.
    Session {
        /// The agent session that owns the terminal.
        session_id: String,
    },
    /// A project terminal spawned at a project's repo root, with no agent.
    Project {
        /// The project that owns the terminal.
        project_id: String,
    },
    /// A standalone terminal, owned by no agent and no project, carrying the
    /// directory it opened in with home collapsed to `~`: the row's second line and
    /// the sidebar search key.
    Standalone {
        /// The directory the terminal opened in, home collapsed to `~`.
        cwd_label: String,
    },
}

impl crate::model::TerminalOwner {
    /// Project the owner onto the wire, exhaustively, so a new owner kind cannot
    /// reach the browser untagged. `cwd` is the spawn directory, not a live probe:
    /// this feeds the spine's change fingerprint, which a `cd` must not churn.
    pub(crate) fn to_view(&self, cwd: &std::path::Path) -> TerminalOwnerView {
        match self.as_ref() {
            crate::model::TerminalOwnerRef::Session(id) => TerminalOwnerView::Session {
                session_id: id.to_string(),
            },
            crate::model::TerminalOwnerRef::Project(id) => TerminalOwnerView::Project {
                project_id: id.to_string(),
            },
            crate::model::TerminalOwnerRef::Standalone => TerminalOwnerView::Standalone {
                cwd_label: crate::home_path::shorten_home(cwd),
            },
        }
    }
}

/// A terminal projected for web clients.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct TerminalView {
    /// The terminal's unique id.
    pub id: String,
    /// Who this terminal belongs to, tagged: terminals arrive as one flat
    /// collection, so each must carry its own owner.
    pub owner: TerminalOwnerView,
    /// The terminal's display label.
    pub label: String,
    /// Whether the terminal's PTY has emitted any output yet.
    pub has_output: bool,
    /// Whether this terminal is busy ([`crate::engine::Engine::terminal_is_working`]):
    /// streaming output, or a foreground app running even while quiet. Typing is
    /// excluded, as it is for an agent tab.
    pub working: bool,
    /// Whether the user is typing into this terminal, which is disjoint from
    /// `working`.
    pub typing: bool,
    /// The command running in the terminal's foreground, `None` when the shell
    /// itself is idle there. The engine refreshes it slowly
    /// ([`crate::engine::FOREGROUND_REFRESH_INTERVAL`]), so it churns little.
    pub foreground_cmd: Option<String>,
    /// The manual drag position, ascending: an agent terminal's own, or the row's
    /// for a terminal in a row. The base order both surfaces render before the
    /// active sort mode applies.
    pub sort_order: u64,
    /// Terminal spawn time, RFC 3339, in the same representation as
    /// [`SessionView::created_at`] so one "recently created" order spans both.
    pub created_at: String,
    /// Terminal last-activity time, RFC 3339, falling back to `created_at` when the
    /// terminal has emitted nothing yet; it backs the shared "recently updated"
    /// order.
    pub updated_at: String,
    /// The connection id holding input and sizing ownership of this PTY, or `None`
    /// when nobody drives it. The engine always projects `None`: the web layer's
    /// registry stamps the value onto the built spine.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub input_owner: Option<String>,
    /// The raw `User-Agent` behind [`Self::input_owner`], when it sent one, so a
    /// page with no socket can still name who drives the row.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub input_owner_device: Option<String>,
    /// A project or standalone terminal's place in the agents list: the agent its
    /// row sits after, absent for the top. An agent's own terminals are not list
    /// rows and never carry it.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub list_after: Option<String>,
    /// The agents-list row a project or standalone terminal is a tab of, and its
    /// place there.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub row: Option<TerminalRowPlaceView>,
}

/// Where a project or standalone terminal sits in its row: one list row per
/// row id, its tabs in `tab_index` order.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct TerminalRowPlaceView {
    /// The row's id (`trow-N`), fixed for the row's whole life whichever of its tabs
    /// close, and what a whole-row request names.
    pub id: String,
    /// This terminal's place among the row's open tabs, from 0. The tab at 0 is
    /// the one the row is named after.
    pub tab_index: usize,
    /// How many open tabs the row has; its closing ones are not counted.
    pub tab_count: usize,
}

/// A terminal a person closed whose shell has not exited yet, drawn in its
/// place until it does: it takes no typing, and closing it again with force
/// stops its shell at once.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct ClosingTerminalView {
    /// The terminal's id, which a close with force names.
    pub id: String,
    /// Who the terminal belonged to.
    pub owner: TerminalOwnerView,
    /// Its label as it was when it was closed.
    pub label: String,
    /// The manual position it sorts by, as [`TerminalView::sort_order`]: its row's
    /// while the row is open, else its own as it was when it was closed.
    pub sort_order: u64,
    /// Its spawn time, RFC 3339, as [`TerminalView::created_at`].
    pub created_at: String,
    /// When it last printed as it was closed, RFC 3339, as
    /// [`TerminalView::updated_at`].
    pub updated_at: String,
    /// The program it ran in the foreground as it was closed, which the list's
    /// search still matches, as [`TerminalView::foreground_cmd`].
    pub foreground_cmd: Option<String>,
    /// The agent its row sits after in the agents list, as
    /// [`TerminalView::list_after`].
    #[serde(skip_serializing_if = "Option::is_none")]
    pub list_after: Option<String>,
    /// The row a project or standalone terminal is a tab of, and its place there.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub row: Option<ClosingRowPlaceView>,
    /// The connection id driving the row it is drawn in, as
    /// [`TerminalView::input_owner`]: a row whose every tab is closing has no
    /// open terminal to say who drives it. The engine leaves it `None`.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub input_owner: Option<String>,
    /// The raw `User-Agent` behind [`Self::input_owner`], when it sent one.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub input_owner_device: Option<String>,
}

/// Where a closing terminal sits in its row, among the open ones.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct ClosingRowPlaceView {
    /// The row's id (`trow-N`).
    pub id: String,
    /// How many of the row's open tabs come before it: it is drawn just before
    /// the open tab whose `tab_index` is this, or last.
    pub open_tabs_before: usize,
    /// What the row is named and sorted by while every tab of it is closing;
    /// absent while any tab of it is open.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub list_row: Option<ClosingListRowView>,
}

/// What a terminal row whose every tab is closing is named and sorted by in
/// the agents list: what it was named and sorted by just before its last open
/// tabs closed, as [`crate::engine::Engine::closing_row_keys`] says.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct ClosingListRowView {
    /// The name it sorts by.
    pub name: String,
    /// When its oldest tab then was spawned, RFC 3339.
    pub created_at: String,
    /// When its tabs then last printed, RFC 3339.
    pub updated_at: String,
}

/// An agent's tab a person closed whose program has not exited yet, drawn in
/// its place in the strip until it does. Its stored row is already gone, so it
/// cannot be started, typed into or moved; closing it again with force stops its
/// program at once.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct ClosingTabView {
    /// The tab's id, which a close with force names.
    pub id: String,
    /// The provider it was running.
    pub provider: String,
    /// Its strip label, numbered with the agent's open tabs and its other
    /// closing ones, as [`Engine::tab_strip_labels`] numbers them.
    pub label: String,
    /// When it was created, in milliseconds since the epoch.
    pub created_at_ms: i64,
    /// How many of the agent's open tabs come before it in the strip: it is
    /// drawn just before the open tab whose `order` is this, or last.
    pub open_tabs_before: usize,
}

/// The base order of the flat terminal collection: `sort_order`, then a row's tabs
/// together in tab order, then the id so the order never depends on the map.
fn sort_terminal_views(terminals: &mut [TerminalView]) {
    terminals.sort_by(|a, b| {
        let place = |view: &TerminalView| {
            (
                view.sort_order,
                view.row.as_ref().map(|row| (row.id.clone(), row.tab_index)),
                view.id.clone(),
            )
        };
        place(a).cmp(&place(b))
    });
}

/// The wire shape of [`crate::tab_verdict::TabRunVerdict`]: the enum flattened
/// into a stable kind plus that kind's payload, so a browser can word the sentence.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub(crate) struct TabRunVerdictView {
    /// One of `launch_failed`, `exited`, `exited_unknown` or `rapid_clean_exit`. A
    /// client that does not recognise a kind must fall back to its generic sentence
    /// rather than printing the kind.
    pub ending: String,
    /// The exit status, for `exited` only.
    pub status: Option<u32>,
    /// The spawn error, for `launch_failed` only.
    pub error: Option<String>,
    /// When the run ended, on the server's run clock, fixed for the life of the
    /// verdict so an aging verdict never changes the published document.
    pub ended_at: u64,
    /// The last visible non-blank lines of the run, already capped and
    /// character-truncated by the engine.
    pub excerpt: Vec<String>,
    /// For `conversation_missing`: `gone`, `open_elsewhere` or `did_not_open`.
    pub wording: Option<&'static str>,
    /// For `conversation_blocked`: why, the agent and tab in the way, and that
    /// agent's name.
    pub blocked: Option<BlockedView>,
}

/// The wire shape of [`crate::conversation::Blocked`].
#[derive(Debug, Clone, PartialEq, Serialize)]
pub(crate) struct BlockedView {
    /// `open_in_another_tab` or `folder_has_another`.
    pub reason: &'static str,
    /// The agent in the way.
    pub session_id: String,
    /// The tab in the way.
    pub tab_id: String,
    /// That agent's name.
    pub agent_label: String,
}

impl TabRunVerdictView {
    fn of(verdict: &crate::tab_verdict::TabRunVerdict) -> Self {
        use crate::tab_verdict::TabRunEnding;
        let wording = match &verdict.ending {
            TabRunEnding::ConversationMissing { wording } => Some(wording.wire()),
            _ => None,
        };
        let blocked = match &verdict.ending {
            TabRunEnding::ConversationBlocked { blocked } => Some(BlockedView {
                reason: match blocked.reason {
                    crate::conversation::BlockReason::OpenInAnotherTab => "open_in_another_tab",
                    crate::conversation::BlockReason::FolderHasAnother => "folder_has_another",
                },
                session_id: blocked.session_id.clone(),
                tab_id: blocked.tab_id.clone(),
                agent_label: blocked.agent_label.clone(),
            }),
            _ => None,
        };
        Self {
            wording,
            blocked,
            ending: verdict.ending.wire_kind().to_string(),
            status: verdict.ending.status(),
            error: verdict.ending.error().map(str::to_string),
            ended_at: verdict.ended_at_run_clock(),
            excerpt: verdict.excerpt.clone(),
        }
    }
}

/// One provider tab of an agent, projected for the tab strip. The session-slot
/// tab is the one named by `SessionView::slot_tab_id`, wherever it sits; no tab is
/// privileged for resume, which is decided per provider by liveness.
#[derive(Debug, Clone, PartialEq, Serialize)]
#[expect(
    clippy::struct_excessive_bools,
    reason = "independent facts about a tab sent to the web client as JSON booleans"
)]
pub struct AgentTabView {
    /// Tab id. Matches `SessionView::slot_tab_id` for the session-slot tab.
    pub id: String,
    /// Effective provider name (the running pin if a swap happened while live,
    /// otherwise the tab's configured provider).
    pub provider: String,
    /// Position in the strip from 0, display ordering only: no tab is privileged
    /// (resume is decided at launch by liveness, not position).
    pub order: u32,
    /// When the tab was created, in milliseconds since the epoch: duplicate provider
    /// labels are numbered by it, so a tab keeps its name when dragged.
    pub created_at_ms: i64,
    /// Whether this tab's PTY is actively streaming (per-tab hysteresis boolean).
    pub working: bool,
    /// Whether the user is currently typing into this tab, which is disjoint from
    /// `working`.
    pub typing: bool,
    /// Whether this specific tab needs attention (unacknowledged). The tab strip
    /// marks the flagged tab's pill; the sidebar rolls this up across tabs.
    pub needs_attention: bool,
    /// Whether this tab's last turn failed, and its CLI has reported nothing
    /// else since.
    pub turn_failed: bool,
    /// Whether that failure is one nobody has looked at yet.
    pub turn_failed_unseen: bool,
    /// Whether this tab's PTY has emitted any output yet.
    pub has_output: bool,
    /// Whether a live PTY exists for this tab right now; a dormant tab has none, and
    /// the web renders its dormant card from this flag without subscribing.
    pub has_live_process: bool,
    /// The names of the variables dux held back from this tab's live process, sorted;
    /// never their values. Empty when none is live.
    pub held_back_variables: Vec<String>,
    /// Whether this tab's last run ended badly, meaningful only while
    /// `has_live_process` is false: the web starts a not-yet-running tab on
    /// selection and shows a failed one its diagnosis card instead.
    pub last_run_failed: bool,
    /// Why the last run ended badly, when, and the last lines it had on screen;
    /// `None` exactly when `last_run_failed` is false. Ended at a run-clock reading
    /// so an aging verdict does not churn the document.
    pub(crate) last_run_verdict: Option<TabRunVerdictView>,
    /// Whether dux keeps this tab's own conversation with its provider, so
    /// starting it reopens that conversation.
    pub conversation_tracked: bool,
    /// Whether closing this tab will show the command that opens its conversation,
    /// which only a used, tracked conversation of the tab's own CLI has.
    pub close_shows_command: bool,
    /// What starting this tab does instead of continuing, when another agent in
    /// its folder makes it start a new conversation; `None` otherwise.
    pub start_note: Option<crate::prose::Prose>,
    /// What this tab's live process launched with, `None` when none is live. It
    /// rides the spine because a launch or termination refreshes the spine, and it
    /// is per tab because two tabs of one provider can differ.
    pub drop_paste: Option<DropPasteView>,
    /// The ownership-registry participant id that currently owns input for this
    /// tab's PTY, or `None`. The engine leaves it `None`; the serving layer overlays
    /// its live registry snapshot before fingerprinting.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub input_owner: Option<String>,
    /// The raw `User-Agent` behind [`Self::input_owner`], when it sent one, stamped
    /// by the same overlay.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub input_owner_device: Option<String>,
}

/// Everything the browser needs to write a dropped file's path into one pane:
/// the form the path takes, and the CLI that will read it. They are published
/// together because mixing sources would describe a CLI that is not there.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct DropPasteView {
    /// The paste form, normalized to a name [`crate::config::WebDragDropPaste`]
    /// recognizes; a misspelled value resolves to `"bare"` here.
    pub form: String,
    /// The file name of the command being run, which identifies the CLI receiving
    /// the paste. Not the block name: a provider's name and its command are
    /// independent.
    pub command_name: String,
    /// The most characters of a pasted path the CLI named by `command_name` still
    /// takes as a file; `None` for no limit.
    pub char_limit: Option<usize>,
}

impl DropPasteView {
    /// The view of a paste in `form` into the command whose file name is
    /// `command_name`, which names the CLI whatever the provider's `cli` setting says.
    fn new(form: crate::config::WebDragDropPaste, command_name: &str) -> Self {
        Self {
            form: form.as_str().to_string(),
            command_name: command_name.to_string(),
            char_limit: crate::known_cli::KnownCli::by_name(command_name)
                .and_then(crate::known_cli::KnownCli::attachment_char_limit),
        }
    }
}

/// A repository on a git host.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct RepositoryView {
    /// The host it lives on.
    pub host: String,
    /// The repository, as `owner/name`.
    pub owner_repo: String,
}

/// A pull request projected for web clients.
#[derive(Debug, Clone, PartialEq, Serialize)]
#[expect(
    clippy::struct_excessive_bools,
    reason = "independent facts about a pull request sent to the web client as JSON booleans"
)]
pub struct PrView {
    /// The pull request's number.
    pub number: u64,
    /// "open" | "draft" | "merged" | "closed"
    pub state: String,
    /// The pull request's title.
    pub title: String,
    /// The pull request's web address.
    pub url: String,
    /// The same as [`Self::attached`], under the name a page built before
    /// an agent could have several pull requests reads.
    pub overridden: bool,
    /// The GitHub host it lives on.
    pub host: String,
    /// Its repository, as `owner/name`.
    pub owner_repo: String,
    /// Whether it lives in the agent's own repository, so a surface can name
    /// it `#418` rather than `acme/infra#77`.
    pub own_repo: bool,
    /// The branch it merges from, once GitHub has said.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub head_branch: Option<String>,
    /// dux found it on one of the agent's branches.
    pub found: bool,
    /// The user attached it.
    pub attached: bool,
    /// Why a hidden one is hidden; absent on one the agent shows.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub hidden_reason: Option<PrHiddenReason>,
    /// When it was opened on GitHub (RFC 3339).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub created_at: Option<String>,
    /// When GitHub last changed it.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub updated_at: Option<String>,
    /// When it was closed.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub closed_at: Option<String>,
    /// When it was merged.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub merged_at: Option<String>,
}

/// Why one of an agent's pull requests is listed with the hidden ones.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, serde::Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PrHiddenReason {
    /// The user hid it, and can show it again.
    ByYou,
    /// It is finished and `[ui] hide_finished_pull_requests` hides it beside a
    /// live one, so only turning the setting off shows it again.
    Finished,
}

/// Which pull request a change names: its host, repository and number.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, serde::Deserialize)]
pub struct PrKeyView {
    /// The GitHub host.
    pub host: String,
    /// The repository, as `owner/name`.
    pub owner_repo: String,
    /// The pull request's number.
    pub number: u64,
}

impl From<&crate::model::PrKey> for PrKeyView {
    fn from(key: &crate::model::PrKey) -> Self {
        Self {
            host: key.host.clone(),
            owner_repo: key.owner_repo.clone(),
            number: key.number,
        }
    }
}

impl PrKeyView {
    /// The key this names.
    #[must_use]
    pub fn key(&self) -> crate::model::PrKey {
        crate::model::PrKey::new(self.host.clone(), self.owner_repo.clone(), self.number)
    }
}

/// One branch an agent's worktree has been on, with its pull requests.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct PrBranchView {
    /// The branch's name now.
    pub name: String,
    /// The names a rename moved it away from, oldest first.
    pub former_names: Vec<String>,
    /// Whether the agent is on it now.
    pub current: bool,
    /// When dux first saw the agent on it (RFC 3339), absent for one not
    /// recorded yet.
    pub first_seen_at: Option<String>,
    /// Its pull requests, shown ones first in the agent's order, then the
    /// hidden ones.
    pub prs: Vec<PrKeyView>,
}

/// The branch list behind the Pull requests views.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct PrBranchesView {
    /// Every branch, newest first.
    pub branches: Vec<PrBranchView>,
    /// The pull requests, shown or hidden, that are on none of them.
    pub on_no_listed_branch: Vec<PrKeyView>,
}

/// A single changed file projected for web clients (used by the per-session
/// changed-files REST read `GET /api/v1/sessions/:id/changes`).
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct ChangedFileView {
    /// The git status code.
    pub status: String,
    /// The path, relative to the working copy.
    pub path: String,
    /// Lines added.
    pub additions: usize,
    /// Lines removed.
    pub deletions: usize,
    /// The file's modification time and size at the read, which move on an edit that keeps the
    /// status and line counts. Omitted for a folder row or a file whose metadata could not be read.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub stamp: Option<String>,
    /// Whether git calls the file binary, so it has no line counts.
    pub binary: bool,
    /// True when a `.gitattributes` `-diff` rule excludes the path from diffs: like
    /// a binary it has no line counts, but it is text the editor opens, so the two
    /// must not read the same.
    pub diff_excluded: bool,
    /// Where a rename came from, so a browser can tell the source directory's
    /// listing moved too; omitted for every other status.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub renamed_from: Option<String>,
    /// Present only on a row standing for a whole folder, flattened onto the row;
    /// absent on an ordinary file row, so a client that predates folding reads every
    /// file row exactly as before.
    #[serde(flatten)]
    pub folder: Option<FolderView>,
    /// True when the entry's on-disk name is not valid UTF-8, so it is shown
    /// lossily and cannot be opened in the editor. Omitted when false.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub non_utf8_name: bool,
}

/// What a folder row stands for on the wire. See
/// [`crate::model::ChangedFileKind`] for what folds and why.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum FolderView {
    /// A folder standing for `file_count` files at any depth, or a lazy plain
    /// folder whose `file_count` is omitted until opened. Fields are omitted
    /// when there is nothing to say: no nested repositories, or no fingerprint for a
    /// folder too large. The fingerprint is hex, since 64 bits do not survive JSON.
    Directory {
        /// How many files the folder stands for, at any depth; absent when the
        /// folder has not been read yet.
        #[serde(skip_serializing_if = "Option::is_none")]
        file_count: Option<usize>,
        /// Repositories of their own inside the folder; omitted when there are none.
        #[serde(skip_serializing_if = "is_zero")]
        nested_repositories: usize,
        /// Worktrees of this same repository inside the folder, counted apart
        /// from repositories of their own. Omitted when there are none.
        #[serde(skip_serializing_if = "is_zero")]
        linked_worktrees: usize,
        /// The folder's fingerprint as hex text; omitted when the folder was too large to
        /// fingerprint.
        #[serde(skip_serializing_if = "Option::is_none")]
        fingerprint: Option<String>,
        /// Staged side only: repositories of their own inside the folder that
        /// staging it left out. Omitted when there are none.
        #[serde(skip_serializing_if = "is_zero")]
        nested_repositories_not_staged: usize,
        /// Staged side only: worktrees of this repository inside the folder
        /// that staging it left out. Omitted when there are none.
        #[serde(skip_serializing_if = "is_zero")]
        linked_worktrees_not_staged: usize,
        /// The bare repositories inside the folder (worktree-relative paths), whose
        /// files `file_count` includes but a delete keeps.
        #[serde(skip_serializing_if = "Vec::is_empty")]
        bare_repositories: Vec<String>,
        /// How many of `file_count` sit inside those bare repositories.
        /// Omitted when there are none.
        #[serde(skip_serializing_if = "is_zero")]
        files_in_bare_repositories: usize,
        /// Repositories of their own and worktrees of this repository inside
        /// the folder, worktree-relative. Omitted when there are none.
        #[serde(skip_serializing_if = "Vec::is_empty")]
        repositories_inside: Vec<String>,
    },
    /// An untracked repository of its own, which is not looked inside.
    NestedRepository,
    /// A linked worktree of this same repository placed inside the worktree,
    /// which dux does not delete (the worktree manager removes it).
    LinkedWorktree,
    /// A symbolic link in a plain folder, listed without following its target.
    Symlink,
}

impl FolderView {
    /// The wire form of a row's kind, `None` for an ordinary file.
    pub fn from_kind(kind: &crate::model::ChangedFileKind) -> Option<Self> {
        match kind {
            crate::model::ChangedFileKind::File => None,
            crate::model::ChangedFileKind::Symlink => Some(Self::Symlink),
            crate::model::ChangedFileKind::Directory(contents) => Some(Self::Directory {
                file_count: Some(contents.file_count),
                nested_repositories: contents.nested_repositories,
                linked_worktrees: contents.linked_worktrees,
                fingerprint: contents.fingerprint.map(|print| format!("{print:016x}")),
                nested_repositories_not_staged: contents.repositories_not_staged,
                linked_worktrees_not_staged: contents.worktrees_not_staged,
                bare_repositories: contents.bare_repositories.clone(),
                files_in_bare_repositories: contents.files_in_bare_repositories,
                repositories_inside: contents.repositories_inside.clone(),
            }),
            crate::model::ChangedFileKind::LazyDirectory { fingerprint } => Some(Self::Directory {
                file_count: None,
                nested_repositories: 0,
                linked_worktrees: 0,
                fingerprint: fingerprint.map(|print| format!("{print:016x}")),
                nested_repositories_not_staged: 0,
                linked_worktrees_not_staged: 0,
                bare_repositories: Vec::new(),
                files_in_bare_repositories: 0,
                repositories_inside: Vec::new(),
            }),
            crate::model::ChangedFileKind::NestedRepository => Some(Self::NestedRepository),
            crate::model::ChangedFileKind::LinkedWorktree => Some(Self::LinkedWorktree),
        }
    }
}

#[expect(
    clippy::trivially_copy_pass_by_ref,
    reason = "serde's skip_serializing_if hands the predicate a reference to the field"
)]
fn is_zero(count: &usize) -> bool {
    *count == 0
}

/// One process inside a sampled tree, projected for web clients.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct ProcessInfoView {
    /// The process's name.
    pub name: String,
    /// The process id.
    pub pid: u32,
    /// Its CPU use, as a percentage of the whole machine (100 is every core fully busy).
    pub cpu_percent: f32,
    /// Its resident memory, in bytes.
    pub rss_bytes: u64,
    /// True for the entry that IS the row's root process, which the breakdown
    /// includes so it sums to the row total.
    pub is_root: bool,
}

/// One resource-monitor row projected for web clients, a separate type from
/// [`crate::worker::ResourceStats`] because it is the wire contract: the browser
/// joins a row to the spine by `id`, never by parsing `label`.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct ResourceStatsView {
    /// The spine id to join on: a tab id for `agent`, a terminal id for `terminal`;
    /// absent for the `dux` and `total` rows.
    pub id: Option<String>,
    /// One of `dux`, `agent`, `terminal`, `total`.
    pub kind: String,
    /// Human-readable description. Display only; never parse it.
    pub label: String,
    /// The root process's id, when the row has one.
    pub pid: Option<u32>,
    /// A percentage of the whole machine in the cores dux can use; it can read past
    /// 100 (fractional quotas, short bursts, sampling noise), so no surface may
    /// clamp it.
    pub cpu_percent: f32,
    /// The resident memory of the whole tree, in bytes.
    pub rss_bytes: u64,
    /// How many processes the tree holds.
    pub process_count: usize,
    /// The processes in the tree, the root included.
    pub children: Vec<ProcessInfoView>,
    /// Whether the breakdown carries anything beyond the row itself, computed here
    /// rather than from `children.length` so both surfaces apply one rule.
    pub has_breakdown: bool,
}

impl ResourceStatsView {
    /// Project sampled engine rows onto the wire, preserving order (the
    /// collector emits dux first and total last).
    pub fn from_stats(rows: Vec<ResourceStats>) -> Vec<Self> {
        rows.into_iter()
            .map(|r| Self {
                has_breakdown: r.has_breakdown(),
                id: r.id,
                kind: match r.kind {
                    ResourceKind::Dux => "dux",
                    ResourceKind::Agent => "agent",
                    ResourceKind::Terminal => "terminal",
                    ResourceKind::Total => "total",
                }
                .to_string(),
                label: r.label,
                pid: r.pid,
                cpu_percent: r.cpu_percent,
                rss_bytes: r.rss_bytes,
                process_count: r.process_count,
                children: r
                    .children
                    .into_iter()
                    .map(|c| ProcessInfoView {
                        name: c.name,
                        pid: c.pid,
                        cpu_percent: c.cpu_percent,
                        rss_bytes: c.rss_bytes,
                        is_root: c.is_root,
                    })
                    .collect(),
            })
            .collect()
    }
}

impl ProjectView {
    fn from_project(p: &Project) -> Self {
        Self {
            id: p.id.clone(),
            name: p.name.clone(),
            path: p.path.clone(),
            default_provider: p.default_provider.as_str().to_string(),
            explicit_default_provider: p
                .explicit_default_provider
                .as_ref()
                .map(|pk| pk.as_str().to_string()),
            auto_reopen_agents: p.auto_reopen_agents,
            startup_command: p.startup_command.clone(),
            env: p.env.clone(),
            current_branch: p.current_branch.clone(),
            branch_status: match p.branch_status {
                ProjectBranchStatus::Leading => "leading",
                ProjectBranchStatus::NotLeading => "not_leading",
                ProjectBranchStatus::Unknown => "unknown",
            }
            .to_string(),
            path_missing: p.path_missing,
            leading_branch: p.leading_branch.clone(),
            created_at: p.created_at.map_or_default(|dt| dt.to_rfc3339()),
            delete_question: String::new(),
        }
    }
}

impl PrView {
    /// Project one of an agent's pull requests, `own` being what is known of
    /// the agent's own repository.
    fn from_pr(
        own: crate::engine::pull_requests::OwnRepository<'_>,
        pr: &crate::model::AgentPr,
    ) -> Self {
        let time = |at: Option<chrono::DateTime<chrono::Utc>>| at.map(|at| at.to_rfc3339());
        Self {
            overridden: pr.attached,
            number: pr.number,
            state: pr.state.word().to_string(),
            // Stored rows may predate the stripping at the gh boundary.
            title: crate::bidi::strip_bidi_controls(&pr.title),
            url: pr.url.clone(),
            host: pr.host.clone(),
            owner_repo: pr.owner_repo.clone(),
            own_repo: own.holds(pr),
            head_branch: pr.head_branch.clone(),
            found: pr.found,
            attached: pr.attached,
            hidden_reason: None,
            created_at: time(pr.gh_created_at),
            updated_at: time(pr.gh_updated_at),
            closed_at: time(pr.gh_closed_at),
            merged_at: time(pr.gh_merged_at),
        }
    }
}

impl MacroView {
    fn from_entry(name: &str, entry: &crate::config::MacroEntry) -> Self {
        Self {
            name: name.to_string(),
            text: entry.text.clone(),
            surface: entry.surface.as_config_str().to_string(),
        }
    }
}

impl Engine {
    /// Project the projects/sessions/sidebar spine served via
    /// `GET /api/v1/workspace`, pushed on `/ws/events` and read by the thin
    /// per-resource endpoints, so REST and change detection share one projection.
    pub fn spine(&self) -> SpineView {
        // Group extra tabs by session id once, so each per-session projection costs
        // only its own tab count instead of rescanning every tab map entry.
        let mut extras_by_session: std::collections::HashMap<&str, Vec<&crate::model::AgentTab>> =
            std::collections::HashMap::new();
        for t in self.agent_tabs.values() {
            extras_by_session
                .entry(t.session_id.as_str())
                .or_default()
                .push(t);
        }
        SpineView {
            projects: self
                .projects
                .iter()
                .map(|project| ProjectView {
                    delete_question: self.project_delete_question(&project.id).digest(),
                    ..ProjectView::from_project(project)
                })
                .collect(),
            sessions: self
                .sessions
                .iter()
                .map(|s| {
                    let extras = extras_by_session
                        .get(s.id.as_str())
                        .map_or(&[][..], std::vec::Vec::as_slice);
                    self.project_session(s, extras)
                })
                .collect(),
            terminals: self.terminal_views(),
            closing_terminals: self.closing_terminal_views(),
            sidebar: crate::sidebar::build_sidebar(
                &self.projects,
                &self.sessions,
                &self.project_ids_with_terminals(),
                self.config.ui.empty_project_separator_min_projects,
            ),
        }
    }

    /// Project one companion terminal into its [`TerminalView`], shared by both
    /// build sites so their field set cannot drift.
    fn terminal_view(&self, id: &str, t: &crate::model::CompanionTerminal) -> TerminalView {
        let row = self.terminal_rows.row_of(id);
        TerminalView {
            id: id.to_string(),
            owner: t.owner.to_view(t.client.spawn_dir()),
            // Always `None` here: PTY ownership lives in the web layer's
            // registry, so the spine overlay stamps it. See the field's doc.
            input_owner: None,
            input_owner_device: None,
            label: t.label.clone(),
            has_output: t.client.has_output(),
            working: self.terminal_is_working(id),
            typing: self.is_typing(id),
            foreground_cmd: t.foreground_cmd.clone(),
            sort_order: row.map_or(t.sort_order, |(_, row)| row.sort_order),
            list_after: row.and_then(|(_, row)| row.list_after.clone()),
            row: row.map(|(row_id, row)| {
                let open: Vec<&String> = row
                    .tabs
                    .iter()
                    .filter(|tab| self.companion_terminals.contains_key(tab.as_str()))
                    .collect();
                TerminalRowPlaceView {
                    id: row_id.to_string(),
                    tab_index: open.iter().position(|tab| *tab == id).unwrap_or(0),
                    tab_count: open.len(),
                }
            }),
            created_at: t.created_at.to_rfc3339(),
            // The wall clock of the last activity, recorded when it happened so every
            // rebuild reads the same; no activity yet falls back to the spawn time.
            updated_at: self
                .terminal_activity_at
                .get(id)
                .unwrap_or(&t.created_at)
                .to_rfc3339(),
        }
    }

    /// EVERY companion terminal as one flat, owner-bearing list, ordered by the
    /// manual `sort_order`: the single terminal projection, with no per-owner
    /// variant to forget to extend.
    pub(crate) fn terminal_views(&self) -> Vec<TerminalView> {
        let mut terminals: Vec<TerminalView> = self
            .companion_terminals
            .iter()
            .map(|(id, t)| self.terminal_view(id, t))
            .collect();
        sort_terminal_views(&mut terminals);
        terminals
    }

    /// Every terminal owned by `owner`, in the same order as the flat
    /// [`Engine::terminal_views`]. The thin REST reads nest a terminal inside its
    /// owner and re-nest through this, which is why it is public.
    pub fn terminal_views_for_owner(
        &self,
        owner: crate::model::TerminalOwnerRef<'_>,
    ) -> Vec<TerminalView> {
        let mut terminals: Vec<TerminalView> = self
            .companion_terminals
            .iter()
            .filter(|(_, t)| t.owner.as_ref() == owner)
            .map(|(id, t)| self.terminal_view(id, t))
            .collect();
        sort_terminal_views(&mut terminals);
        terminals
    }

    /// The project ids that own at least one live or closing project terminal, so
    /// the sidebar never sinks a project with one below the "no agents" separator.
    pub(crate) fn project_ids_with_terminals(&self) -> std::collections::HashSet<String> {
        self.companion_terminals
            .values()
            .map(|t| &t.owner)
            .chain(
                self.closing_terminals()
                    .into_iter()
                    .map(|(_, terminal)| &terminal.owner),
            )
            .filter_map(|owner| match owner.as_ref() {
                crate::model::TerminalOwnerRef::Project(pid) => Some(pid.to_string()),
                // Neither kind keeps a project row above the "no agents" separator: a
                // session terminal's agent is already listed, and a standalone one has
                // no project.
                crate::model::TerminalOwnerRef::Session(_)
                | crate::model::TerminalOwnerRef::Standalone => None,
            })
            .collect()
    }

    /// Every terminal a person closed whose shell has not exited yet, in the base
    /// order of [`Engine::terminal_views`]; one whose agent or project is gone is
    /// left out.
    pub fn closing_terminal_views(&self) -> Vec<ClosingTerminalView> {
        /// Where a terminal sorts: its manual position, its row and place in the
        /// row, then its id.
        type Place = (u64, Option<(String, usize)>, String);
        let mut placed: Vec<(Place, ClosingTerminalView)> = self
            .closing_terminals()
            .into_iter()
            .filter(|(_, terminal)| self.terminal_owner_exists(&terminal.owner))
            .map(|(id, terminal)| {
                let spawn_dir = self
                    .terminating_ptys
                    .iter()
                    .find(|entry| entry.id == id)
                    .map_or_else(std::path::PathBuf::new, |entry| {
                        entry.client.spawn_dir().to_path_buf()
                    });
                let row = self.terminal_rows.row_of(id);
                let place = row.map(|(row_id, row)| {
                    let at = row.tabs.iter().position(|tab| tab == id).unwrap_or(0);
                    let open_tabs_before = row.tabs[..at]
                        .iter()
                        .filter(|tab| self.companion_terminals.contains_key(tab.as_str()))
                        .count();
                    (row_id.to_string(), at, open_tabs_before)
                });
                let sort_order = row.map_or(terminal.sort_order, |(_, row)| row.sort_order);
                let view = ClosingTerminalView {
                    id: id.to_string(),
                    owner: terminal.owner.to_view(&spawn_dir),
                    label: terminal.label.clone(),
                    sort_order,
                    created_at: terminal.created_at.to_rfc3339(),
                    updated_at: terminal.updated_at.to_rfc3339(),
                    foreground_cmd: terminal.foreground_cmd.clone(),
                    list_after: row.and_then(|(_, row)| row.list_after.clone()),
                    row: place
                        .as_ref()
                        .map(|(row_id, _, open_tabs_before)| ClosingRowPlaceView {
                            id: row_id.clone(),
                            open_tabs_before: *open_tabs_before,
                            list_row: self.closing_row_keys(row_id).map(|keys| {
                                ClosingListRowView {
                                    name: keys.name.to_string(),
                                    created_at: keys.created_at.to_rfc3339(),
                                    updated_at: keys.updated_at.to_rfc3339(),
                                }
                            }),
                        }),
                    input_owner: None,
                    input_owner_device: None,
                };
                let key = (
                    sort_order,
                    place.map(|(row_id, at, _)| (row_id, at)),
                    id.to_string(),
                );
                (key, view)
            })
            .collect();
        placed.sort_by(|a, b| a.0.cmp(&b.0));
        placed.into_iter().map(|(_, view)| view).collect()
    }

    /// Whether the agent or project a terminal belonged to is still here.
    fn terminal_owner_exists(&self, owner: &crate::model::TerminalOwner) -> bool {
        match owner.as_ref() {
            crate::model::TerminalOwnerRef::Session(id) => self.sessions.iter().any(|s| s.id == id),
            crate::model::TerminalOwnerRef::Project(id) => self.projects.iter().any(|p| p.id == id),
            crate::model::TerminalOwnerRef::Standalone => true,
        }
    }

    /// The tabs of `s` a person closed whose program has not exited yet, in strip
    /// order, each placed among the open tabs (`extra_tabs` and the slot tab) by
    /// the strip position it was closed at.
    fn closing_tab_views(
        &self,
        s: &AgentSession,
        extra_tabs: &[&crate::model::AgentTab],
    ) -> Vec<ClosingTabView> {
        let slot_position = self.slot_tab_positions.get(&s.id).copied().unwrap_or(0);
        let open: Vec<i64> = extra_tabs
            .iter()
            .map(|tab| tab.sort_order)
            .chain(std::iter::once(slot_position))
            .collect();
        let labels = self.tab_strip_labels(SessionIdRef::new(&s.id));
        self.closing_tabs_of(&s.id)
            .into_iter()
            .map(|(id, tab)| ClosingTabView {
                id: id.to_string(),
                provider: tab.provider.as_str().to_string(),
                label: labels
                    .iter()
                    .find(|(tab_id, _)| tab_id.as_str() == id)
                    .map_or_else(
                        || tab.provider.as_str().to_string(),
                        |(_, label)| label.clone(),
                    ),
                created_at_ms: tab.created_ms,
                open_tabs_before: open
                    .iter()
                    .filter(|position| **position < tab.position)
                    .count(),
            })
            .collect()
    }

    /// Project a single session into its [`SessionView`] exactly as
    /// [`Engine::spine`] does, so the per-session REST read can project only the
    /// requested session. Its terminals ride the spine's one flat collection.
    fn project_session(
        &self,
        s: &AgentSession,
        extra_tabs: &[&crate::model::AgentTab],
    ) -> SessionView {
        // The sidebar-facing status ORs over any live tab; the persisted
        // `desired_running` intent stays agent-level. Tab ids come from `extra_tabs`.
        let has_output = std::iter::once(s.slot_tab_id())
            .chain(extra_tabs.iter().map(|t| TabIdRef::new(&t.id)))
            .any(|id| {
                self.providers
                    .get(id)
                    .is_some_and(super::pty::PtyClient::has_output)
            });
        // Every fact rolls up any-tab: the sidebar row shows the agent's highest tab.
        let status = std::iter::once(s.slot_tab_id())
            .chain(extra_tabs.iter().map(|t| TabIdRef::new(&t.id)))
            .fold(
                crate::engine::tab_status::TabStatus::default(),
                |status, id| status.or(self.tab_status(id.as_str())),
            );
        // Typing rolls up any-tab too, and is disjoint from `working`, which excludes it.
        let typing = self.session_is_typing(&s.id);
        let tabs = self.strip_tab_views(s, extra_tabs);
        let conversation = if self.provider_continues(&s.provider) {
            ConversationResume::Resumes
        } else {
            ConversationResume::StartsFresh
        };
        let recreate = self
            .recreate_working_copy_inputs(&s.id)
            .map(|inputs| RecreateView {
                running: inputs.running_tabs,
                restart_offer: inputs.restart_offer,
            });
        let rows = self.agent_prs.get(&s.id).map_or(&[][..], Vec::as_slice);
        let own =
            crate::engine::pull_requests::OwnRepository::of(self.pr_own_repos.get(&s.id), rows);
        let ordered = crate::pr_list::order(rows, self.pr_sort_mode(&s.id), self.finished_prs());
        let prs: Vec<PrView> = ordered
            .visible
            .iter()
            .map(|pr| PrView::from_pr(own, pr))
            .collect();
        let prs_hidden: Vec<PrView> = ordered
            .hidden
            .iter()
            .map(|pr| PrView {
                hidden_reason: Some(if ordered.hidden_as_finished(pr) {
                    PrHiddenReason::Finished
                } else {
                    PrHiddenReason::ByYou
                }),
                ..PrView::from_pr(own, pr)
            })
            .collect();
        SessionView {
            id: s.id.clone(),
            title: s.title.clone(),
            provider: s.provider.as_str().to_string(),
            workspace: AgentWorkspaceView::from_workspace(
                &s.workspace,
                self.folder_repo_status(&s.id),
                conversation,
                recreate,
                if self.no_branch_checked_out(&s.id) {
                    crate::worker::BranchCheckout::NoBranch
                } else {
                    crate::worker::BranchCheckout::OnBranch
                },
                self.worktree_replaced(&s.id)
                    .then(|| crate::working_copy::REPLACED_WORKING_COPY_INFO_LINE.to_string()),
                self.worktree_replaced(&s.id)
                    .then(|| self.directory_out_of_reach_reason(&s.id))
                    .flatten(),
            ),
            status: s.status.as_str().to_string(),
            auto_reopen_enabled: s.auto_reopen_enabled,
            pr: prs.first().cloned(),
            prs,
            prs_hidden,
            own_repository: self.search_repository(&s.id).map(|own| RepositoryView {
                host: own.host.clone(),
                owner_repo: own.owner_repo.clone(),
            }),
            rename_warning_pr: self.rename_open_pull_request(&s.id),
            pr_sort: self.pr_sort_mode(&s.id).stored_text(),
            pr_revision: self.pr_revision.get(&s.id).copied().unwrap_or_default(),
            slot_tab_id: s.slot_tab_id().to_string(),
            detachable: self.is_detachable(&s.id),
            tabs,
            closing_tabs: self.closing_tab_views(s, extra_tabs),
            has_output,
            working: status.working,
            typing,
            needs_attention: status.needs_you,
            turn_failed: status.turn_failed(),
            turn_failed_unseen: status.turn_failed_unseen(),
            created_at: s.created_at.to_rfc3339(),
            updated_at: s.updated_at.to_rfc3339(),
            last_focused_tab: s.last_focused_tab.clone(),
        }
    }

    /// An agent's tabs in strip order: every tab by its position, the slot tab
    /// wherever the user left it. Each carries its index as `order`.
    fn strip_tab_views(
        &self,
        s: &AgentSession,
        extra_tabs: &[&crate::model::AgentTab],
    ) -> Vec<AgentTabView> {
        let mut extras: Vec<_> = extra_tabs.to_vec();
        extras.sort_by(|a, b| crate::model::tab_display_order(a, b));
        let slot_position = self.slot_tab_positions.get(&s.id).copied().unwrap_or(0);
        let slot_index = crate::model::slot_tab_index(&extras, slot_position);
        let mut tabs: Vec<AgentTabView> = Vec::with_capacity(extras.len() + 1);
        let next_order = |tabs: &Vec<AgentTabView>| {
            u32::try_from(tabs.len()).expect("an agent has far fewer than 2^32 tabs")
        };
        for (i, t) in extras.iter().enumerate() {
            if i == slot_index {
                let order = next_order(&tabs);
                tabs.push(self.tab_view(s, s.slot_tab_id(), &self.running_provider_for(s), order));
            }
            let effective = self
                .running_provider_pins
                .get(TabIdRef::new(&t.id))
                .cloned()
                .unwrap_or_else(|| t.provider.clone());
            let order = next_order(&tabs);
            tabs.push(self.tab_view(s, TabIdRef::new(&t.id), &effective, order));
        }
        if slot_index >= extras.len() {
            let order = next_order(&tabs);
            tabs.push(self.tab_view(s, s.slot_tab_id(), &self.running_provider_for(s), order));
        }
        tabs
    }

    /// Project one tab id into an [`AgentTabView`] from the tab-keyed runtime maps.
    /// `order` is display position only; no tab is privileged.
    fn tab_view(
        &self,
        s: &AgentSession,
        id: &TabIdRef,
        provider: &ProviderKind,
        order: u32,
    ) -> AgentTabView {
        let status = self.tab_status(id.as_str());
        AgentTabView {
            // The wire keeps plain strings: an id leaving the engine is bytes a
            // browser stores, not an id dux is still reasoning about.
            id: id.as_str().to_string(),
            provider: provider.as_str().to_string(),
            order,
            created_at_ms: self.tab_created_ms(s, id),
            working: status.working,
            typing: self.is_typing(id.as_str()),
            needs_attention: status.needs_you,
            turn_failed: status.turn_failed(),
            turn_failed_unseen: status.turn_failed_unseen(),
            has_output: self
                .providers
                .get(id)
                .is_some_and(super::pty::PtyClient::has_output),
            has_live_process: self.providers.contains_key(id),
            held_back_variables: self
                .providers
                .get(id)
                .map_or_default(|client| client.held_back_variables().to_vec()),
            last_run_failed: self.tab_last_run_failed(id.as_str()),
            last_run_verdict: self.tab_run_verdict(id.as_str()).map(TabRunVerdictView::of),
            conversation_tracked: self.provider_is_tracked(provider),
            close_shows_command: self.closing_shows_conversation_command(id, provider),
            start_note: self.stopped_tab_start_note(s, id),
            // Both halves come from the one recorded launch entry, never topped up
            // from current config: an edit after the launch does not reach a running
            // process.
            drop_paste: self
                .launched_drop_paste
                .get(id)
                .map(|l| DropPasteView::new(l.form, &l.command_name)),
            // Always `None` from the engine: the web layer's registry overlays it
            // (see the field doc).
            input_owner: None,
            input_owner_device: None,
        }
    }

    /// Project only the session with `id`, serving `GET /api/v1/sessions/:id`
    /// without building the whole spine.
    pub fn session_view(&self, id: &str) -> Option<SessionView> {
        self.sessions.iter().find(|s| s.id == id).map(|s| {
            let extras: Vec<&crate::model::AgentTab> = self
                .agent_tabs
                .values()
                .filter(|t| t.session_id == s.id)
                .collect();
            self.project_session(s, &extras)
        })
    }

    /// Every configured provider's name, sorted.
    fn available_providers(&self) -> Vec<String> {
        let mut available_providers: Vec<String> =
            self.config.providers.commands.keys().cloned().collect();
        available_providers.sort();
        available_providers
    }

    /// How a drop pastes into each provider, by block name: what config says and
    /// nothing else. A launched tab's own entry rides the spine, because a launch
    /// and a termination refresh the spine, not the config document.
    fn provider_drop_paste(&self) -> BTreeMap<String, DropPasteView> {
        self.config
            .providers
            .commands
            .iter()
            .map(|(name, provider)| {
                (
                    name.clone(),
                    DropPasteView::new(
                        provider.resolved_web_dragdrop_paste(),
                        &provider.command_file_name(),
                    ),
                )
            })
            .collect()
    }

    /// The compose bar mode dux uses, by name.
    fn compose_bar_name(&self) -> String {
        crate::config_effective::effective_compose_bar(&self.config.ui.compose_bar)
            .as_str()
            .to_string()
    }

    /// The clipboard passthrough mode dux uses, by name, with the master switch
    /// resolved in.
    fn clipboard_passthrough_name(&self) -> String {
        crate::config_effective::effective_clipboard_passthrough(&self.config.capabilities)
            .as_str()
            .to_string()
    }

    /// How the agent list is sorted, by name.
    fn agent_sort_name(&self) -> String {
        crate::config_effective::agent_sort_name(crate::config_effective::effective_agent_sort(
            &self.config.ui.agent_sort,
        ))
        .to_string()
    }

    /// Where the pull-request banner sits, by name.
    fn pr_banner_position_name(&self) -> String {
        crate::config_effective::effective_pr_banner_position(&self.config.ui.pr_banner_position)
            .as_str()
            .to_string()
    }

    /// Every macro, in the config's order.
    fn macro_views(&self) -> Vec<MacroView> {
        self.config
            .macros
            .entries
            .iter()
            .map(|(name, entry)| MacroView::from_entry(name, entry))
            .collect()
    }

    /// Project the build-/config-static snapshot served once via
    /// `GET /api/v1/bootstrap` and invalidated by `config.changed`.
    pub fn bootstrap(&self) -> BootstrapView {
        let defaults = &self.config.defaults;
        BootstrapView {
            available_providers: self.available_providers(),
            provider_warnings: self.provider_command_warnings(),
            provider_notes: self.provider_tracking_notes(),
            provider_drop_paste: self.provider_drop_paste(),
            macros: self.macro_views(),
            macros_version: crate::wire::macros_version(&self.config.macros),
            welcome_tips: crate::welcome::web_tips(),
            dux_version: crate::display_version().to_string(),
            randomize_agent_names_by_default: defaults.enable_randomized_pet_name_by_default,
            copy_uncommitted_changes_by_default: defaults.copy_uncommitted_changes_by_default,
            gh_available: self.pr_agent_command_available(),
            github_integration: self.config.ui.github_integration,
            github_hosts: self.clone_github_hosts(),
            copy_on_select: self.config.ui.copy_on_select,
            terminal_font_family: crate::config_effective::effective_terminal_font_family(
                &self.config.ui.terminal_font_family,
            ),
            terminal_font_size: crate::config::normalized_terminal_font_size(
                self.config.ui.terminal_font_size,
            ),
            // Normalized here because `set_settings` and the raw config editor both
            // put a value in memory without going through `load_config`.
            compose_bar: self.compose_bar_name(),
            mobile_accessory_bar: self.config.ui.mobile_accessory_bar,
            upload_write_gitignore: self.config.ui.upload_write_gitignore,
            upload_pasted_text_chars: crate::config::normalized_upload_pasted_text_chars(
                self.config.ui.upload_pasted_text_chars,
            ),
            auto_reopen_agents: self.config.ui.auto_reopen_agents,
            attention_grace_seconds: self.config.ui.attention_grace_seconds,
            hint_toast_limit: self.config.ui.hint_toast_limit,
            web_notifications: self.config.capabilities.web_notifications,
            hyperlinks: self.config.capabilities.hyperlinks,
            // The `passthrough` master switch is resolved in, so the browser reads
            // one answer; `web_notifications` is published untouched above.
            clipboard_passthrough: self.clipboard_passthrough_name(),
            pr_banner_position: self.pr_banner_position_name(),
            hide_finished_pull_requests: self.config.ui.hide_finished_pull_requests,
            tailscale_mode: self.config.server.tailscale_mode().as_str().to_string(),
            // Always `false` here: `--no-tailscale` is the serving process's own
            // fact, and the bootstrap route injects it.
            tailscale_forced_no: false,
            agent_sort: self.agent_sort_name(),
            agent_scrollback_lines: self.config.ui.agent_scrollback_lines,
            show_changes_pane: self.config.ui.show_changes_pane,
            global_env: self.config.env.clone(),
            global_env_version: crate::wire::global_env_version(&self.config.env),
            status_clear_seconds: self.config.ui.status_clear_seconds,
            // Through the same clamp every shutdown path uses, so the browser
            // quotes the wait it will actually get.
            shutdown_timeout_seconds: crate::config::shutdown_grace(
                self.config.shutdown_timeout_seconds,
            )
            .as_secs(),
            title: crate::config_effective::effective_server_title(&self.config.server.title),
            favicon: crate::config_effective::effective_server_favicon(&self.config.server.favicon),
            agent_tabs_max: self.agent_tabs_max(),
            always_show_tab_strip: self.config.ui.always_show_tab_strip,
            tab_reaches_agent: self.config.ui.tab_reaches_agent,
            nerd_font_icons: self.config.ui.nerd_font_icons,
            extended_keys: crate::config_effective::effective_extended_keys(
                &self.config.ui.extended_keys,
            )
            .as_str()
            .to_string(),
            attention_indicator: self.config.ui.attention_indicator,
            attention_on_bell: self.config.ui.attention_on_bell,
            global_default_provider: self.config.default_provider().as_str().to_string(),
            providers_version: crate::wire::providers_version(&self.config),
            welcome_screen: WelcomeScreenView::from_core(crate::welcome_screen::welcome_screen(
                &self.paths.config_path,
            )),
            website_url: crate::urls::WEBSITE.to_string(),
            // Always `None` here: the pending screen lives in the web server's
            // memory, and the bootstrap route injects it.
            pending_first_load: None,
            disable_automated_welcome_screen: self.config.ui.disable_automated_welcome_screen,
            disable_release_notes: self.config.ui.disable_release_notes,
            file_drop_max_bytes: self.config.server.file_drop_max_bytes,
            // Every rule (0 meaning the default, a ceiling, a deadline above the
            // beat) is applied here once, by the same functions `dux config get`
            // reports.
            replay_wait_seconds: self.config.server.replay_wait_seconds,
            reconnect_backoff_cap_seconds:
                crate::config_effective::effective_reconnect_backoff_cap_seconds(
                    self.config.server.reconnect_backoff_cap_seconds,
                ),
            reconnect_attempts: self.config.server.reconnect_attempts,
            reconnect_attempt_timeout_seconds:
                crate::config_effective::effective_reconnect_attempt_timeout_seconds(
                    self.config.server.reconnect_attempt_timeout_seconds,
                ),
            changes_request_timeout_seconds:
                crate::config_effective::effective_changes_request_timeout_seconds(
                    self.config.server.changes_request_timeout_seconds,
                ),
            new_agent_request_timeout_seconds: effective_new_agent_request_timeout_seconds(
                self.config.server.new_agent_request_timeout_seconds,
            ),
            heartbeat_seconds: crate::config_effective::effective_heartbeat_seconds(
                self.config.server.heartbeat_seconds,
            ),
            heartbeat_deadline_seconds:
                crate::config_effective::effective_heartbeat_deadline_seconds(
                    self.config.server.heartbeat_deadline_seconds,
                    self.config.server.heartbeat_seconds,
                ),
        }
    }

    /// Snapshot the running provider configuration, shipped defaults for
    /// built-ins, current usage across projects/agents/tabs, and save version.
    pub fn providers_view(&self) -> ProvidersView {
        let mut sorted_tabs: Vec<&crate::model::AgentTab> = self.agent_tabs.values().collect();
        sorted_tabs.sort_by(|a, b| {
            a.session_id
                .cmp(&b.session_id)
                .then_with(|| a.sort_order.cmp(&b.sort_order))
                .then_with(|| a.id.cmp(&b.id))
        });

        providers_view_of(&self.config, |name| {
            let projects = self
                .projects
                .iter()
                .filter(|p| {
                    p.explicit_default_provider
                        .as_ref()
                        .is_some_and(|explicit| explicit.as_str() == name)
                })
                .map(|p| ProviderProjectUseView {
                    id: p.id.clone(),
                    name: p.name.clone(),
                })
                .collect();
            let agents = self
                .sessions
                .iter()
                .filter(|s| s.provider.as_str() == name)
                .map(|s| ProviderAgentUseView {
                    id: s.id.clone(),
                    name: s.display_label(),
                    running: self.tab_is_live(s.slot_tab_id()),
                })
                .collect();
            let tabs = sorted_tabs
                .iter()
                .filter(|tab| tab.provider.as_str() == name)
                .map(|tab| {
                    let agent_name = self
                        .session_by_id(&tab.session_id)
                        .map_or_else(|| tab.session_id.clone(), AgentSession::display_label);
                    ProviderTabUseView {
                        id: tab.id.clone(),
                        session_id: tab.session_id.clone(),
                        agent_name,
                        running: self.tab_is_live(TabIdRef::new(&tab.id)),
                    }
                })
                .collect();
            ProviderUsageView {
                is_default: false,
                projects,
                agents,
                tabs,
            }
        })
    }
}

/// The provider set of `config` with its save version, each entry's uses as
/// `uses_of` finds them for its name; `is_default` is filled in here.
pub(crate) fn providers_view_of(
    config: &crate::config::Config,
    mut uses_of: impl FnMut(&str) -> ProviderUsageView,
) -> ProvidersView {
    let default_provider = config.default_provider().as_str().to_string();
    let providers = config
        .providers
        .commands
        .iter()
        .map(|(name, cfg)| {
            let shipped = crate::config::shipped_provider_config(name)
                .map(|stock| ProviderSettingsView::from_config(&stock));
            ProviderEntryView {
                name: name.clone(),
                built_in: shipped.is_some(),
                settings: ProviderSettingsView::from_config(cfg),
                shipped,
                usage: ProviderUsageView {
                    is_default: default_provider == *name,
                    ..uses_of(name)
                },
            }
        })
        .collect();
    ProvidersView {
        version: crate::wire::providers_version(config),
        default_provider,
        providers,
        clis: crate::known_cli::KnownCli::ALL
            .iter()
            .map(|cli| KnownCliView {
                name: cli.as_str().to_string(),
                display_name: cli.display_name().to_string(),
                hook_needs_approval: cli.hook_needs_approval(),
            })
            .collect(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::engine::test_support::{sample_project, sample_session, test_engine};
    use crate::ids::TabId;
    use crate::model::PrState;

    #[test]
    fn dux_version_is_projected() {
        let (engine, _tmp) = test_engine();
        assert_eq!(engine.bootstrap().dux_version, crate::display_version());
    }

    #[test]
    fn projects_and_sessions_are_projected_on_the_spine() {
        let (mut engine, _tmp) = test_engine();
        engine.projects.push(sample_project("p1", "/repo"));
        engine.sessions.push(sample_session("s1", "p1", "feature"));

        let spine = engine.spine();
        assert_eq!(spine.projects.len(), 1);
        assert_eq!(spine.projects[0].id, "p1");
        assert_eq!(spine.projects[0].default_provider, "claude");
        assert_eq!(spine.projects[0].branch_status, "leading");
        assert_eq!(spine.sessions.len(), 1);
        assert_eq!(spine.sessions[0].id, "s1");
        assert_eq!(
            spine.sessions[0].workspace,
            AgentWorkspaceView::Managed {
                project_id: "p1".to_string(),
                branch_name: "feature".to_string(),
                initial_branch: "feature".to_string(),
                branch_provenance: "created".to_string(),
                source_branch: "main".to_string(),
                worktree_path: "/tmp/s1-worktree".to_string(),
                worktree_label: "/tmp/s1-worktree".to_string(),
                worktree_missing: false,
                worktree_replaced: false,
                quiet_reason: String::new(),
                no_branch_checked_out: false,
                // The fixture agent runs claude, which resumes per directory.
                conversation_resumes: true,
                recreate: None,
                recreate_refused: None,
            }
        );
        assert_eq!(spine.sessions[0].status, "detached");
    }

    /// `overridden` lives on `PrView` (so "overridden without a PR" is
    /// unrepresentable) and flips with the shown row's attached flag, which
    /// is also what makes a detach observable to the web's sessions fingerprint
    /// before the PR data itself changes.
    #[test]
    fn session_pr_view_carries_the_overridden_flag() {
        let (mut engine, _tmp) = test_engine();
        engine.projects.push(sample_project("p1", "/repo"));
        engine.sessions.push(sample_session("s1", "p1", "feature"));
        engine.agent_prs.insert(
            "s1".to_string(),
            vec![crate::model::AgentPr::found(
                &crate::model::PrInfo {
                    number: 12,
                    state: crate::model::PrState::Open,
                    title: "Pinned".to_string(),
                    host: "github.com".to_string(),
                    owner_repo: "fork/r".to_string(),
                    url: "https://github.com/fork/r/pull/12".to_string(),
                    ..Default::default()
                },
                chrono::Utc::now(),
            )],
        );

        let pr = engine.spine().sessions[0].pr.clone().expect("pr view");
        assert!(!pr.overridden, "autodetected PRs are not overridden");

        engine.agent_prs.get_mut("s1").unwrap()[0].attached = true;
        let pr = engine.spine().sessions[0].pr.clone().expect("pr view");
        assert!(pr.overridden, "a pinned PR reports overridden");
    }

    #[test]
    fn session_view_exposes_initial_and_source_branch() {
        let (mut engine, _tmp) = test_engine();
        engine.projects.push(sample_project("p1", "/repo"));
        let mut s = sample_session("s1", "p1", "cur");
        s.workspace
            .as_managed_mut()
            .expect("managed test session")
            .initial_branch = "orig".into();
        s.workspace
            .as_managed_mut()
            .expect("managed test session")
            .source_branch = "main".into();
        engine.sessions.push(s);

        let view = &engine.spine().sessions[0];
        let AgentWorkspaceView::Managed {
            branch_name,
            initial_branch,
            source_branch,
            ..
        } = &view.workspace
        else {
            panic!("a managed agent must project the managed variant");
        };
        assert_eq!(branch_name, "cur");
        assert_eq!(initial_branch, "orig");
        assert_eq!(source_branch, "main");
    }

    #[test]
    fn session_view_carries_branch_provenance_for_the_delete_dialog() {
        // The browser's delete confirm has to say whether the branch goes or
        // stays, so the projection has to tell it which kind of agent this is.
        let (mut engine, _tmp) = test_engine();
        engine.projects.push(sample_project("p1", "/repo"));
        let mut s = sample_session("s1", "p1", "develop");
        s.workspace
            .as_managed_mut()
            .expect("managed test session")
            .branch_provenance = crate::model::BranchProvenance::AttachedExisting;
        engine.sessions.push(s);

        let view = &engine.spine().sessions[0];
        let json = serde_json::to_value(view).expect("serialize");
        assert_eq!(json["workspace"]["kind"], "managed");
        assert_eq!(json["workspace"]["branch_provenance"], "attached");
    }

    /// The wire half of the either/or: a standalone agent's payload carries a
    /// folder and no branch fields AT ALL, so there is no empty string on the
    /// wire for a client to mistake for a branch. The tag is what the browser
    /// switches on, mirroring `TerminalOwnerView`.
    #[test]
    fn a_standalone_agent_projects_a_folder_workspace_with_no_git_fields() {
        let (mut engine, _tmp) = test_engine();
        engine
            .sessions
            .push(crate::engine::test_support::sample_standalone_session(
                "sa1",
                "/home/someone/notes",
            ));

        let view = &engine.spine().sessions[0];
        let json = serde_json::to_value(view).expect("serialize");
        assert_eq!(json["workspace"]["kind"], "folder");
        assert_eq!(json["workspace"]["folder_path"], "/home/someone/notes");
        assert_eq!(json["workspace"]["created_by_dux"], false);
        for absent in [
            "branch_name",
            "initial_branch",
            "source_branch",
            "branch_provenance",
            "project_id",
            "worktree_path",
        ] {
            assert!(
                json["workspace"][absent].is_null(),
                "{absent} must not exist on a folder workspace, got {json}"
            );
        }
        // An unprobed folder is honest about not knowing yet, and its quiet
        // sentence travels with it so both surfaces say the same thing.
        assert_eq!(json["workspace"]["repo_status"], "unprobed");
        assert!(
            json["workspace"]["quiet_reason"]
                .as_str()
                .expect("a quiet reason")
                .contains("still looking")
        );
    }

    /// The detach confirmation quotes how long dux will wait, so the number has
    /// to reach the browser. Clamped on the way out, because that is the value
    /// the wait will actually use.
    #[test]
    fn the_shutdown_grace_is_projected_on_bootstrap() {
        let (mut engine, _tmp) = test_engine();
        engine.config.shutdown_timeout_seconds = 45;
        assert_eq!(engine.bootstrap().shutdown_timeout_seconds, 45);

        engine.config.shutdown_timeout_seconds = u16::MAX;
        assert_eq!(
            engine.bootstrap().shutdown_timeout_seconds,
            u64::from(crate::config::MAX_SHUTDOWN_TIMEOUT_SECONDS),
            "a dialog must not promise a wait the engine would clamp away"
        );
    }

    #[test]
    fn welcome_tips_are_projected_on_bootstrap() {
        let (engine, _tmp) = test_engine();
        assert_eq!(
            engine.bootstrap().welcome_tips,
            crate::welcome::web_tips(),
            "welcome_tips should carry the shared web tips, all of them"
        );
    }

    #[test]
    fn macros_are_projected_in_config_order_with_serde_surface_casing() {
        use crate::config::{MacroEntry, MacroSurface};
        let (mut engine, _tmp) = test_engine();
        // Insert in a non-alphabetical order to prove IndexMap order is preserved.
        engine.config.macros.entries.insert(
            "zebra".to_string(),
            MacroEntry {
                text: "z text".to_string(),
                surface: MacroSurface::Agent,
            },
        );
        engine.config.macros.entries.insert(
            "alpha".to_string(),
            MacroEntry {
                text: "a text".to_string(),
                surface: MacroSurface::Terminal,
            },
        );
        engine.config.macros.entries.insert(
            "beta".to_string(),
            MacroEntry {
                text: "b text".to_string(),
                surface: MacroSurface::Both,
            },
        );

        let boot = engine.bootstrap();
        let names: Vec<&str> = boot.macros.iter().map(|m| m.name.as_str()).collect();
        assert_eq!(names, vec!["zebra", "alpha", "beta"]);
        assert_eq!(boot.macros[0].text, "z text");
        // Surface serializes with the lowercase config serde casing.
        assert_eq!(boot.macros[0].surface, "agent");
        assert_eq!(boot.macros[1].surface, "terminal");
        assert_eq!(boot.macros[2].surface, "both");
    }

    #[test]
    fn macros_reflect_a_config_reload() {
        use crate::config::{MacroEntry, MacroSurface};

        // Held because the reload stores this config's `logging.level` into the
        // process-wide threshold another test may be asserting on.
        let _guard = crate::logger::level_test_guard();
        let (mut engine, _tmp) = test_engine();
        assert_eq!(engine.bootstrap().macros, Vec::<MacroView>::new());

        let mut new_config = engine.config.clone();
        new_config.macros.entries.insert(
            "fresh".to_string(),
            MacroEntry {
                text: "reloaded".to_string(),
                surface: MacroSurface::Both,
            },
        );
        engine
            .apply_reloaded_config(new_config)
            .expect("apply reloaded config");

        let boot = engine.bootstrap();
        assert_eq!(boot.macros.len(), 1);
        assert_eq!(boot.macros[0].name, "fresh");
        assert_eq!(boot.macros[0].text, "reloaded");
        assert_eq!(boot.macros[0].surface, "both");
    }

    /// The listing a stopped dux builds from `config.toml` is the running dux's
    /// own for the same file, but for the agents and tabs only the running one knows.
    #[test]
    fn the_file_s_provider_listing_is_the_running_dux_s() {
        use crate::model::ProviderKind;

        let (mut engine, _tmp) = test_engine();
        engine.config.providers.commands.insert(
            "mytool".to_string(),
            crate::config::ProviderCommandConfig {
                command: "my-cli".to_string(),
                install_hint: Some("brew install my-cli".to_string()),
                ..Default::default()
            },
        );
        engine.config.defaults.provider = "mytool".to_string();
        engine.config.projects.push(crate::config::ProjectConfig {
            id: "p1".to_string(),
            path: "/repo".to_string(),
            name: Some("p1-name".to_string()),
            default_provider: Some("mytool".to_string()),
            leading_branch: None,
            auto_reopen_agents: None,
            startup_command: None,
            env: BTreeMap::new(),
        });
        let mut project = sample_project("p1", "/repo");
        project.explicit_default_provider = Some(ProviderKind::new("mytool"));
        engine.projects.push(project);

        let from_file =
            crate::config_resources::providers_view(&crate::config_resources::ConfigFile {
                raw: String::new(),
                config: engine.config.clone(),
            });
        assert_eq!(from_file, engine.providers_view());
        let mytool = from_file
            .providers
            .iter()
            .find(|entry| entry.name == "mytool")
            .expect("mytool is listed");
        assert!(mytool.usage.is_default && mytool.usage.projects.len() == 1);
    }

    #[test]
    fn project_settings_fields_are_projected() {
        use crate::model::ProviderKind;

        let (mut engine, _tmp) = test_engine();
        let mut project = sample_project("p1", "/repo");
        project.explicit_default_provider = Some(ProviderKind::new("codex"));
        project.auto_reopen_agents = Some(true);
        project.startup_command = Some("npm install".to_string());
        project.env.insert("KEY".to_string(), "value".to_string());
        engine.projects.push(project);

        let vm = engine.spine();

        let p = &vm.projects[0];
        assert_eq!(p.explicit_default_provider.as_deref(), Some("codex"));
        assert_eq!(p.auto_reopen_agents, Some(true));
        assert_eq!(p.startup_command.as_deref(), Some("npm install"));
        assert_eq!(p.env.get("KEY").map(String::as_str), Some("value"));
    }

    #[test]
    fn project_without_settings_has_none() {
        let (mut engine, _tmp) = test_engine();
        engine.projects.push(sample_project("p1", "/repo"));

        let vm = engine.spine();

        let p = &vm.projects[0];
        assert!(p.explicit_default_provider.is_none());
        assert!(p.auto_reopen_agents.is_none());
        assert!(p.startup_command.is_none());
        assert!(p.env.is_empty());
    }

    #[test]
    fn project_leading_branch_and_created_at_are_projected() {
        let (mut engine, _tmp) = test_engine();

        let mut with = sample_project("p1", "/repo");
        with.leading_branch = Some("trunk".to_string());
        let added = chrono::DateTime::parse_from_rfc3339("2026-02-03T04:05:06+00:00")
            .unwrap()
            .with_timezone(&chrono::Utc);
        with.created_at = Some(added);
        engine.projects.push(with);

        let mut without = sample_project("p2", "/repo2");
        without.leading_branch = None;
        without.created_at = None;
        engine.projects.push(without);

        let vm = engine.spine();

        assert_eq!(vm.projects[0].leading_branch.as_deref(), Some("trunk"));
        assert_eq!(vm.projects[0].created_at, added.to_rfc3339());
        assert!(vm.projects[1].leading_branch.is_none());
        assert_eq!(
            vm.projects[1].created_at, "",
            "a project with no store row projects an empty created_at"
        );
    }

    #[test]
    fn session_pr_status_is_projected() {
        let (mut engine, _tmp) = test_engine();
        engine.projects.push(sample_project("p1", "/repo"));
        engine.sessions.push(sample_session("s1", "p1", "feature"));
        // The agent's own repository is the one its worktree's remote names,
        // as the sync reports it.
        engine.process_worker_event(crate::worker::WorkerEvent::PrStatusReady(vec![
            crate::worker::PrStatusResult {
                session_id: "s1".to_string(),
                asked_at: std::time::Instant::now(),
                answers: Vec::new(),
                asked: Vec::new(),
                own_repo: Some(crate::git::GitHubRemote {
                    host: "github.com".to_string(),
                    owner_repo: "Owner/Repo".to_string(),
                }),
            },
        ]));
        engine.agent_prs.insert(
            "s1".to_string(),
            vec![crate::model::AgentPr::found(
                &crate::model::PrInfo {
                    number: 42,
                    state: PrState::Merged,
                    title: "Add the thing".to_string(),
                    host: "github.com".to_string(),
                    owner_repo: "owner/repo".to_string(),
                    url: "https://github.com/owner/repo/pull/42".to_string(),
                    ..Default::default()
                },
                chrono::Utc::now(),
            )],
        );

        let vm = engine.spine();

        let pr = vm.sessions[0]
            .pr
            .as_ref()
            .expect("session should carry projected PR");
        assert_eq!(pr.number, 42);
        assert_eq!(pr.state, "merged");
        assert_eq!(pr.title, "Add the thing");
        assert_eq!(pr.url, "https://github.com/owner/repo/pull/42");

        // A draft from the agent's own repository goes before the merged one,
        // and a hidden one from another repository is listed apart; the
        // revision moves when GitHub says the hidden one merged.
        let rows = engine.agent_prs.get_mut("s1").unwrap();
        rows[0].head_branch = Some("feature".to_string());
        let mut draft = rows[0].clone();
        draft.number = 43;
        draft.state = PrState::Draft;
        let mut other = rows[0].clone();
        other.number = 7;
        other.owner_repo = "acme/infra".to_string();
        other.state = PrState::Open;
        other.found = false;
        other.attached = true;
        other.hidden = true;
        // A row stored before titles were cleaned where they enter.
        other.title = "Infra \u{202E}fix\u{202C}".to_string();
        rows.push(draft);
        rows.push(other);
        let vm = engine.spine();
        let view = &vm.sessions[0];
        let shown: Vec<(u64, &str, bool)> = view
            .prs
            .iter()
            .map(|pr| (pr.number, pr.state.as_str(), pr.own_repo))
            .collect();
        assert_eq!(shown, vec![(43, "draft", true), (42, "merged", true)]);
        assert_eq!(view.pr.as_ref().map(|pr| pr.number), Some(43));
        assert_eq!(view.prs[1].head_branch.as_deref(), Some("feature"));
        // Renaming the branch leaves the open draft on its old name.
        assert_eq!(view.rename_warning_pr, Some(43));
        let hidden = &view.prs_hidden[0];
        assert_eq!(
            (
                hidden.number,
                hidden.own_repo,
                hidden.attached,
                hidden.overridden
            ),
            (7, false, true, true)
        );
        assert_eq!(hidden.title, "Infra fix");
        assert_eq!(view.pr_sort, "automatic");
        let before = view.pr_revision;

        engine.process_worker_event(crate::worker::WorkerEvent::PrStatusReady(vec![
            crate::worker::PrStatusResult {
                session_id: "s1".to_string(),
                asked_at: std::time::Instant::now(),
                asked: Vec::new(),
                own_repo: None,
                answers: vec![crate::worker::PrSyncAnswer::Refreshed(
                    crate::model::PrInfo {
                        number: 7,
                        state: PrState::Merged,
                        title: "PR 7".to_string(),
                        host: "github.com".to_string(),
                        owner_repo: "acme/infra".to_string(),
                        url: "https://github.com/acme/infra/pull/7".to_string(),
                        ..Default::default()
                    },
                )],
            },
        ]));
        let vm = engine.spine();
        assert_eq!(vm.sessions[0].prs_hidden[0].state, "merged");
        assert_ne!(vm.sessions[0].pr_revision, before);
    }

    /// Before any answer has named the agent's own repository, a found pull
    /// request is still its own, and an attached-only one is not.
    #[test]
    fn a_found_pull_request_projects_as_own_before_the_repository_is_known() {
        let (mut engine, _tmp) = test_engine();
        engine.projects.push(sample_project("p1", "/repo"));
        engine.sessions.push(sample_session("s1", "p1", "feature"));
        let info = |number, owner_repo: &str| crate::model::PrInfo {
            number,
            state: PrState::Open,
            host: "github.com".to_string(),
            owner_repo: owner_repo.to_string(),
            ..Default::default()
        };
        let found = crate::model::AgentPr::found(&info(42, "owner/repo"), chrono::Utc::now());
        let mut attached = crate::model::AgentPr::found(&info(7, "acme/infra"), chrono::Utc::now());
        attached.found = false;
        attached.attached = true;
        engine
            .agent_prs
            .insert("s1".to_string(), vec![found, attached]);

        let vm = engine.spine();

        let mut own: Vec<(u64, bool)> = vm.sessions[0]
            .prs
            .iter()
            .map(|pr| (pr.number, pr.own_repo))
            .collect();
        own.sort_unstable();
        assert_eq!(own, vec![(7, false), (42, true)]);
    }

    #[test]
    fn session_without_pr_has_none() {
        let (mut engine, _tmp) = test_engine();
        engine.projects.push(sample_project("p1", "/repo"));
        engine.sessions.push(sample_session("s1", "p1", "feature"));

        let vm = engine.spine();

        assert!(vm.sessions[0].pr.is_none());
    }

    #[test]
    fn session_timestamps_are_projected_as_rfc3339() {
        let (mut engine, _tmp) = test_engine();
        engine.projects.push(sample_project("p1", "/repo"));
        let mut session = sample_session("s1", "p1", "feature");
        let created = chrono::DateTime::parse_from_rfc3339("2026-01-02T03:04:05+00:00")
            .unwrap()
            .with_timezone(&chrono::Utc);
        let updated = chrono::DateTime::parse_from_rfc3339("2026-03-04T05:06:07+00:00")
            .unwrap()
            .with_timezone(&chrono::Utc);
        session.created_at = created;
        session.updated_at = updated;
        engine.sessions.push(session);

        let vm = engine.spine();

        assert_eq!(vm.sessions[0].created_at, created.to_rfc3339());
        assert_eq!(vm.sessions[0].updated_at, updated.to_rfc3339());
    }

    /// Stand up a session `s1` whose worktree exists on disk and whose terminal
    /// command is `cat`, so `create_companion_terminal` can spawn real terminals.
    /// Returns the engine and the tempdir (kept alive by the caller).
    fn engine_with_spawnable_terminals() -> (Engine, tempfile::TempDir) {
        let (mut engine, _cfg) = test_engine();
        let worktree = tempfile::tempdir().expect("worktree dir");
        engine.projects.push(sample_project(
            "p1",
            worktree.path().to_string_lossy().as_ref(),
        ));
        let mut session = sample_session("s1", "p1", "feature");
        session
            .workspace
            .as_managed_mut()
            .expect("managed test session")
            .worktree_path = worktree.path().to_string_lossy().to_string();
        engine.sessions.push(session);
        engine.config.terminal.command = "cat".to_string();
        engine.config.terminal.args = vec![];
        (engine, worktree)
    }

    /// A companion terminal publishes its PTY's input owner exactly the way an
    /// agent tab does, and omits the key entirely when nobody drives it.
    ///
    /// The browser needs it so a terminal's take-over card can tell a stale
    /// driver name from a fresh one. The engine cannot fill the field itself
    /// (ownership lives in the web layer's registry), so the projection starts
    /// it empty and the actor's overlay stamps it.
    #[test]
    fn a_terminal_view_carries_an_input_owner_that_is_omitted_while_unowned() {
        let (mut engine, _worktree) = engine_with_spawnable_terminals();
        let (id, _) = engine
            .create_companion_terminal("s1", 24, 80)
            .expect("spawn a terminal");

        let mut spine = engine.spine();
        let terminal = spine
            .terminals
            .iter_mut()
            .find(|t| t.id == id)
            .expect("the spawned terminal is projected");
        assert_eq!(
            terminal.input_owner, None,
            "the engine projection must leave ownership to the web layer's overlay"
        );
        let json = serde_json::to_string(&terminal).expect("serialize");
        assert!(
            !json.contains("input_owner"),
            "an undriven terminal must publish no owner at all (absent, not null): {json}"
        );

        terminal.input_owner = Some("42".to_string());
        let json = serde_json::to_string(&terminal).expect("serialize");
        assert!(
            json.contains(r#""input_owner":"42""#),
            "a driven terminal must publish the owning connection id: {json}"
        );
    }

    #[test]
    fn terminals_are_ordered_by_sort_order_and_reflect_a_reorder() {
        let (mut engine, _worktree) = engine_with_spawnable_terminals();

        let (t1, _) = engine
            .create_companion_terminal("s1", 24, 80)
            .expect("term 1");
        let (t2, _) = engine
            .create_companion_terminal("s1", 24, 80)
            .expect("term 2");
        let (t3, _) = engine
            .create_companion_terminal("s1", 24, 80)
            .expect("term 3");

        // Base order is creation order (ascending sort_order stamped at spawn).
        let order: Vec<String> = engine
            .spine()
            .terminals
            .iter()
            .map(|t| t.id.clone())
            .collect();
        assert_eq!(order, vec![t1.clone(), t2.clone(), t3.clone()]);

        // A reorder rewrites the base order the viewmodel emits.
        engine
            .apply(crate::engine::Command::ReorderTerminals {
                terminal_ids: vec![t3.clone(), t1.clone(), t2.clone()],
            })
            .expect("reorder");

        let reordered: Vec<String> = engine
            .spine()
            .terminals
            .iter()
            .map(|t| t.id.clone())
            .collect();
        assert_eq!(reordered, vec![t3, t1, t2]);
    }

    #[test]
    fn terminal_updated_at_reflects_pty_activity_else_created_at() {
        use std::time::Instant;

        let (mut engine, _worktree) = engine_with_spawnable_terminals();
        let (tid, _) = engine
            .create_companion_terminal("s1", 24, 80)
            .expect("term");

        let view = engine.spine().terminals[0].clone();
        assert_eq!(view.id, tid);
        assert_eq!(
            view.updated_at, view.created_at,
            "with no PTY activity, updated_at mirrors created_at"
        );

        // Stamp fresh activity: updated_at now tracks the activity, at or after
        // the spawn time.
        engine.pty_activity.insert(tid.clone(), Instant::now());
        engine.terminal_activity_at.insert(
            tid.clone(),
            chrono::Utc::now() + chrono::Duration::seconds(1),
        );
        let after = engine.spine().terminals[0].clone();
        assert_ne!(
            after.updated_at, after.created_at,
            "fresh PTY activity moves updated_at off created_at"
        );
        let created = chrono::DateTime::parse_from_rfc3339(&after.created_at).unwrap();
        let updated = chrono::DateTime::parse_from_rfc3339(&after.updated_at).unwrap();
        assert!(
            updated >= created,
            "updated_at ({updated}) must be at or after created_at ({created})"
        );
    }

    /// A terminal's activity time is the wall clock when its output arrived,
    /// read from the poll that saw it, and reads the same on every rebuild.
    #[test]
    fn terminal_updated_at_is_the_wall_clock_of_its_activity() {
        let (mut engine, _worktree) = engine_with_spawnable_terminals();
        let (tid, _) = engine
            .create_companion_terminal("s1", 24, 80)
            .expect("term");
        // Past the reader's post-resize quiet window, so the write below is
        // the change the poll stamps.
        std::thread::sleep(std::time::Duration::from_millis(600));
        engine.poll_pty_activity();
        engine.terminal_activity_at.remove(&tid);
        let before = chrono::Utc::now();
        engine.companion_terminals[&tid]
            .client
            .write_bytes(b"hello\n")
            .expect("write to terminal");
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(3);
        while !engine.terminal_activity_at.contains_key(&tid) {
            assert!(std::time::Instant::now() < deadline, "no activity stamped");
            std::thread::sleep(std::time::Duration::from_millis(20));
            engine.poll_pty_activity();
        }
        let after = chrono::Utc::now();
        let first = engine.spine().terminals[0].updated_at.clone();
        let stamped = chrono::DateTime::parse_from_rfc3339(&first).unwrap();
        assert!(
            before <= stamped && stamped <= after,
            "{before} {stamped} {after}"
        );
        assert_eq!(engine.spine().terminals[0].updated_at, first);
    }

    #[test]
    fn session_without_provider_is_not_working() {
        let (mut engine, _tmp) = test_engine();
        engine.projects.push(sample_project("p1", "/repo"));
        engine.sessions.push(sample_session("s1", "p1", "feature"));

        let vm = engine.spine();

        assert!(
            !vm.sessions[0].working,
            "a session with no PTY activity should project working=false"
        );
    }

    #[test]
    fn session_with_recent_activity_is_working() {
        use std::time::Instant;

        let (mut engine, _tmp) = test_engine();
        engine.projects.push(sample_project("p1", "/repo"));
        engine.sessions.push(sample_session("s1", "p1", "feature"));
        // Stamp the activity map directly rather than spinning up a real
        // PtyClient: the projection only reads `is_agent_streaming`, which keys
        // off this map, so a fresh timestamp is sufficient and avoids spawning
        // a child process in a unit test.
        engine
            .pty_activity
            .insert("s1-slot".to_string(), Instant::now());

        let vm = engine.spine();

        assert!(
            vm.sessions[0].working,
            "a session stamped with fresh PTY activity should project working=true"
        );
    }

    #[test]
    fn any_tab_activity_lights_the_sidebar() {
        use std::time::Instant;

        let (mut engine, _tmp) = test_engine();
        engine.projects.push(sample_project("p1", "/repo"));
        engine.sessions.push(sample_session("s1", "p1", "feature"));
        // An extra tab of s1, with its own id.
        engine.agent_tabs.insert(
            TabId::new("t1"),
            crate::model::AgentTab {
                id: "t1".to_string(),
                session_id: "s1".to_string(),
                provider: crate::model::ProviderKind::new("codex"),
                sort_order: 1,
                created_at: chrono::Utc::now(),
            },
        );
        // Only the extra tab is streaming; the session-slot tab (s1) is idle.
        engine.pty_activity.insert("t1".to_string(), Instant::now());

        let vm = engine.spine();
        let session = &vm.sessions[0];

        // Sidebar status now reflects ANY tab: an extra tab streaming lights the
        // row even though the session-slot tab is idle (no tab is privileged).
        assert!(
            session.working,
            "activity on any tab must light the sidebar"
        );

        assert_eq!(session.tabs.len(), 2);
        assert_eq!(session.tabs[0].id, "s1-slot");
        assert_eq!(session.tabs[0].order, 0);
        assert!(!session.tabs[0].working);
        assert_eq!(session.tabs[1].id, "t1");
        assert_eq!(session.tabs[1].order, 1);
        assert_eq!(session.tabs[1].provider, "codex");
        assert!(session.tabs[1].working, "the extra tab itself is streaming");
        assert!(
            !session.tabs[1].has_live_process,
            "no PtyClient was inserted"
        );
    }

    #[test]
    fn a_live_tab_names_the_variables_it_was_launched_without() {
        let (mut engine, _tmp) = test_engine();
        engine.projects.push(sample_project("p1", "/repo"));
        engine.sessions.push(sample_session("s1", "p1", "feature"));
        let dir = tempfile::tempdir().expect("dir");
        let allowed = crate::agent_environment::AgentEnvironment::default();
        // Cargo gives every test process this variable, and no group passes it.
        let value = std::env::var("CARGO_MANIFEST_DIR").expect("set by cargo");
        let client = crate::pty::PtyClient::spawn_with_env_opts(
            "/bin/sh",
            &["-c".to_string(), "sleep 5".to_string()],
            dir.path(),
            5,
            40,
            100,
            crate::pty::PtySpawnOptions {
                conversation_reports_of: None,
                answers_status_question: true,
                env: &[],
                track_agent_signals: true,
                identity: &crate::term_identity::TerminalIdentity::default(),
                agent_environment: Some(&allowed),
            },
        )
        .expect("spawn");
        engine
            .providers
            .insert(crate::ids::TabId::new("s1-slot"), client);

        let json = serde_json::to_string(&engine.spine().sessions[0].tabs[0]).expect("json");
        assert!(json.contains("CARGO_MANIFEST_DIR"), "{json}");
        assert!(!json.contains(&value), "names only: {json}");
    }

    /// A failed turn reaches the wire as its two halves, on the tab and on its
    /// agent, and nothing of the text the report carried does.
    #[test]
    fn a_failed_turn_reaches_the_wire_without_the_reports_text() {
        let (mut engine, _tmp) = test_engine();
        engine.config.ui.attention_indicator = true;
        engine.projects.push(sample_project("p1", "/repo"));
        engine.sessions.push(sample_session("s1", "p1", "feature"));
        let dir = tempfile::tempdir().expect("dir");
        // The message reads "secret plan".
        let script = "printf '\\033]7501;state=error:msg=c2VjcmV0IHBsYW4=\\033\\\\'; sleep 5";
        let client = crate::pty::PtyClient::spawn_with_env_opts(
            "/bin/sh",
            &["-c".to_string(), script.to_string()],
            dir.path(),
            5,
            40,
            100,
            crate::pty::PtySpawnOptions {
                conversation_reports_of: None,
                answers_status_question: true,
                env: &[],
                track_agent_signals: true,
                identity: &crate::term_identity::TerminalIdentity::default(),
                agent_environment: None,
            },
        )
        .expect("spawn");
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(10);
        while client.program_status().is_empty() {
            assert!(std::time::Instant::now() < deadline, "no report arrived");
            std::thread::sleep(std::time::Duration::from_millis(5));
        }
        engine
            .providers
            .insert(crate::ids::TabId::new("s1-slot"), client);
        engine.poll_agent_signals();

        let session = &engine.spine().sessions[0];
        for json in [
            serde_json::to_string(session).expect("json"),
            serde_json::to_string(&session.tabs[0]).expect("json"),
        ] {
            assert!(json.contains(r#""turn_failed":true"#), "{json}");
            assert!(json.contains(r#""turn_failed_unseen":true"#), "{json}");
            assert!(!json.contains("secret"), "{json}");
        }
    }

    #[test]
    fn single_tab_session_projects_just_the_session_slot_tab() {
        let (mut engine, _tmp) = test_engine();
        engine.projects.push(sample_project("p1", "/repo"));
        engine.sessions.push(sample_session("s1", "p1", "feature"));

        let vm = engine.spine();
        assert_eq!(vm.sessions[0].tabs.len(), 1);
        assert_eq!(vm.sessions[0].tabs[0].id, "s1-slot");
        assert_eq!(vm.sessions[0].tabs[0].order, 0);
    }

    #[test]
    fn the_session_view_publishes_which_tab_is_the_slot_tab() {
        // The browser reads `slot_tab_id` rather than comparing a tab id against
        // the session id, so the wire has to carry it, and `tabs[0]` has to be the
        // tab it names.
        let (mut engine, _tmp) = test_engine();
        engine.projects.push(sample_project("p1", "/repo"));
        engine.sessions.push(sample_session("s1", "p1", "feature"));
        engine.agent_tabs.insert(
            TabId::new("tab-b"),
            crate::model::AgentTab {
                id: "tab-b".to_string(),
                session_id: "s1".to_string(),
                provider: ProviderKind::new("codex"),
                sort_order: 1,
                created_at: chrono::Utc::now(),
            },
        );

        let vm = engine.spine();
        let session = &vm.sessions[0];
        assert_eq!(
            session.slot_tab_id,
            engine.slot_tab_id_of(SessionIdRef::new("s1")).as_str()
        );
        assert_eq!(session.tabs[0].id, session.slot_tab_id);
        assert_ne!(session.tabs[1].id, session.slot_tab_id);
    }

    /// The web strip and the engine's id ordering are the same comparator, so a
    /// tie on `sort_order` cannot put one pill first here and another there.
    #[test]
    fn the_published_tab_order_matches_the_engines_ordered_tab_ids() {
        let (mut engine, _tmp) = test_engine();
        engine.projects.push(sample_project("p1", "/repo"));
        engine.sessions.push(sample_session("s1", "p1", "feature"));
        let early = chrono::Utc::now();
        let late = early + chrono::Duration::seconds(5);
        for (id, sort_order, created_at) in [
            ("tab-late", 1, late),
            ("tab-early", 1, early),
            ("tab-z", 2, early),
            ("tab-a", 2, early),
        ] {
            engine.agent_tabs.insert(
                TabId::new(id),
                crate::model::AgentTab {
                    id: id.to_string(),
                    session_id: "s1".to_string(),
                    provider: ProviderKind::new("codex"),
                    sort_order,
                    created_at,
                },
            );
        }

        let vm = engine.spine();
        let published: Vec<String> = vm.sessions[0].tabs.iter().map(|t| t.id.clone()).collect();
        let ordered: Vec<String> = engine
            .ordered_tab_ids_for_session(SessionIdRef::new("s1"))
            .into_iter()
            .map(|id| id.as_str().to_string())
            .collect();
        assert_eq!(published, ordered);
        // And that order is the comparator's, not insertion order.
        assert_eq!(
            published[1..],
            ["tab-early", "tab-late", "tab-a", "tab-z"].map(String::from)
        );
    }

    #[test]
    fn the_published_tabs_follow_the_strip_with_the_slot_tab_anywhere() {
        let (mut engine, _tmp) = test_engine();
        engine.projects.push(sample_project("p1", "/repo"));
        let session = sample_session("s1", "p1", "feature");
        engine.session_store.create_session(&session).unwrap();
        engine.sessions.push(session);
        for id in ["t2", "t3"] {
            let tab = crate::model::AgentTab {
                id: id.to_string(),
                session_id: "s1".to_string(),
                provider: ProviderKind::new("codex"),
                sort_order: 1,
                created_at: chrono::Utc::now(),
            };
            engine.session_store.insert_agent_tab(&tab).unwrap();
            engine.agent_tabs.insert(TabId::new(id), tab);
        }
        engine
            .apply(crate::engine::Command::ReorderAgentTabs {
                session_id: "s1".to_string(),
                tab_ids: ["t3", "s1-slot", "t2"].map(String::from).to_vec(),
            })
            .expect("reorder");

        let view = &engine.spine().sessions[0];

        let published: Vec<(&str, u32)> =
            view.tabs.iter().map(|t| (t.id.as_str(), t.order)).collect();
        assert_eq!(published, vec![("t3", 0), ("s1-slot", 1), ("t2", 2)]);
        assert_eq!(view.slot_tab_id, "s1-slot");
    }

    #[test]
    fn the_published_slot_tab_moves_with_a_promotion() {
        // What a browser sees after the first tab is closed: the pointer names
        // the promoted tab, that tab leads the strip, and it appears exactly
        // once (it is the slot now, so it is no longer an extra as well).
        let (mut engine, _tmp) = test_engine();
        engine.projects.push(sample_project("p1", "/repo"));
        let session = sample_session("s1", "p1", "feature");
        engine.session_store.create_session(&session).unwrap();
        engine.sessions.push(session);
        for (id, order) in [("tab-b", 1), ("tab-c", 2)] {
            let tab = crate::model::AgentTab {
                id: id.to_string(),
                session_id: "s1".to_string(),
                provider: ProviderKind::new("codex"),
                sort_order: order,
                created_at: chrono::Utc::now(),
            };
            engine.session_store.insert_agent_tab(&tab).unwrap();
            engine.agent_tabs.insert(TabId::new(id), tab);
        }

        engine.close_tab("s1", "s1-slot").expect("promotion");

        let vm = engine.spine();
        let session = &vm.sessions[0];
        assert_eq!(session.slot_tab_id, "tab-b");
        assert_eq!(
            session
                .tabs
                .iter()
                .map(|t| t.id.as_str())
                .collect::<Vec<_>>(),
            vec!["tab-b", "tab-c"]
        );
        assert_eq!(session.tabs[0].order, 0);
    }

    /// Reap until no closed program is left waiting.
    fn reap_every_close(engine: &mut Engine) {
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
        while !engine.terminating_ptys.is_empty() {
            assert!(std::time::Instant::now() < deadline, "never reaped");
            engine.reap_terminating_ptys();
            std::thread::sleep(std::time::Duration::from_millis(20));
        }
    }

    /// A closed terminal leaves the live collection at once and is drawn from
    /// its own collection, in its row's place, until its shell is gone.
    #[test]
    fn a_closed_terminal_is_listed_only_as_closing_in_its_rows_place() {
        let (mut engine, _worktree) = engine_with_spawnable_terminals();
        let (first, first_label) = engine
            .create_project_terminal("p1", 24, 80)
            .expect("project terminal");
        let row = engine.terminal_row_id(&first).expect("a row").to_string();
        let (second, _) = engine
            .create_terminal_row_tab(&row, 24, 80)
            .expect("second tab");
        let before = engine.spine();
        assert_eq!(before.closing_terminals, Vec::<ClosingTerminalView>::new());
        let json = serde_json::to_value(&before).expect("serialize");
        assert!(
            json.get("closing_terminals").is_none(),
            "nothing closing publishes no collection: {json}"
        );
        let row_sort_order = before.terminals[0].sort_order;
        let row_list_after = before.terminals[0].list_after.clone();

        engine
            .apply(crate::engine::Command::DeleteTerminal {
                terminal_id: first.clone(),
                force: false,
            })
            .expect("close the first tab");

        let spine = engine.spine();
        let live: Vec<(&str, usize, usize)> = spine
            .terminals
            .iter()
            .map(|t| {
                let place = t.row.as_ref().expect("a row tab");
                (t.id.as_str(), place.tab_index, place.tab_count)
            })
            .collect();
        assert_eq!(live, vec![(second.as_str(), 0, 1)]);
        assert_eq!(
            spine.closing_terminals,
            vec![ClosingTerminalView {
                id: first.clone(),
                owner: TerminalOwnerView::Project {
                    project_id: "p1".to_string()
                },
                label: first_label,
                sort_order: row_sort_order,
                created_at: spine.closing_terminals[0].created_at.clone(),
                updated_at: spine.closing_terminals[0].updated_at.clone(),
                foreground_cmd: None,
                list_after: row_list_after,
                row: Some(ClosingRowPlaceView {
                    id: row.clone(),
                    open_tabs_before: 0,
                    list_row: None,
                }),
                input_owner: None,
                input_owner_device: None,
            }]
        );

        reap_every_close(&mut engine);
        assert_eq!(
            engine.spine().closing_terminals,
            Vec::<ClosingTerminalView>::new()
        );
    }

    /// A row whose tabs closed one by one is named and sorted, once every tab
    /// is closing, by what it was named and sorted by just before: its last
    /// open tab, not its first tab.
    #[test]
    fn a_row_that_becomes_closing_keeps_the_keys_it_had() {
        let (mut engine, _worktree) = engine_with_spawnable_terminals();
        let (first, _) = engine
            .create_project_terminal("p1", 24, 80)
            .expect("project terminal");
        let row = engine.terminal_row_id(&first).expect("a row").to_string();
        let (second, second_label) = engine
            .create_terminal_row_tab(&row, 24, 80)
            .expect("second tab");
        let close = |engine: &mut Engine, terminal_id: &str| {
            engine
                .apply(crate::engine::Command::DeleteTerminal {
                    terminal_id: terminal_id.to_string(),
                    force: false,
                })
                .expect("close");
        };
        close(&mut engine, &first);
        let before = engine
            .spine()
            .terminals
            .into_iter()
            .find(|t| t.id == second)
            .expect("the open tab");

        close(&mut engine, &second);

        let spine = engine.spine();
        let rows: Vec<Option<&ClosingListRowView>> = spine
            .closing_terminals
            .iter()
            .map(|t| t.row.as_ref().and_then(|place| place.list_row.as_ref()))
            .collect();
        let kept = ClosingListRowView {
            name: second_label.clone(),
            created_at: before.created_at.clone(),
            updated_at: before.updated_at.clone(),
        };
        assert_eq!(rows, vec![Some(&kept), Some(&kept)]);
        assert_eq!(engine.terminal_row_name(&row), second_label);
        reap_every_close(&mut engine);
    }

    /// A project with no agents whose only terminal is closing stays above the
    /// "no agents" separator, where its terminal row is drawn.
    #[test]
    fn a_project_whose_only_terminal_is_closing_keeps_its_place_in_the_sidebar() {
        let (mut engine, _worktree) = engine_with_spawnable_terminals();
        let other = tempfile::tempdir().expect("project dir");
        engine.projects.push(sample_project(
            "p2",
            other.path().to_string_lossy().as_ref(),
        ));
        engine.config.ui.empty_project_separator_min_projects = 1;
        let (terminal, _) = engine
            .create_project_terminal("p2", 24, 80)
            .expect("project terminal");
        engine
            .apply(crate::engine::Command::DeleteTerminal {
                terminal_id: terminal,
                force: false,
            })
            .expect("close it");

        let sidebar = engine.spine().sidebar;
        let order: Vec<&str> = sidebar
            .groups
            .iter()
            .map(|g| g.project_id.as_str())
            .collect();
        assert_eq!(order, vec!["p1", "p2"]);
        assert_eq!(sidebar.agentless_start, None, "{sidebar:?}");

        reap_every_close(&mut engine);
        assert_eq!(engine.spine().sidebar.agentless_start, Some(1));
    }

    /// A closing terminal whose agent is gone is not drawn anywhere.
    #[test]
    fn a_closing_terminal_of_a_gone_agent_is_left_out() {
        let (mut engine, _worktree) = engine_with_spawnable_terminals();
        let (terminal, _) = engine
            .create_companion_terminal("s1", 24, 80)
            .expect("agent terminal");
        engine
            .apply(crate::engine::Command::DeleteTerminal {
                terminal_id: terminal.clone(),
                force: false,
            })
            .expect("close it");
        assert_eq!(engine.spine().closing_terminals[0].id, terminal);

        engine.sessions.clear();

        assert_eq!(
            engine.spine().closing_terminals,
            Vec::<ClosingTerminalView>::new()
        );
    }

    /// A closed tab leaves the agent's strip at once and is drawn from the
    /// agent's own closing collection, in its strip place, until its program is
    /// gone.
    #[test]
    fn a_closed_tab_is_listed_only_as_closing_in_its_strip_place() {
        let (mut engine, worktree) = engine_with_spawnable_terminals();
        let session = engine.sessions[0].clone();
        engine.session_store.create_session(&session).unwrap();
        for (id, order) in [("t2", 1), ("t3", 2)] {
            let tab = crate::engine::test_support::sample_tab(id, "s1", "claude", order);
            engine.session_store.insert_agent_tab(&tab).unwrap();
            engine.agent_tabs.insert(TabId::new(id), tab);
        }
        let program =
            crate::pty::PtyClient::spawn_with_env("cat", &[], worktree.path(), 24, 80, 1000, &[])
                .expect("spawn");
        engine.providers.insert(TabId::new("t2"), program);
        let label = engine
            .tab_strip_labels(SessionIdRef::new("s1"))
            .into_iter()
            .find(|(id, _)| id.as_str() == "t2")
            .expect("t2 is on the strip")
            .1;
        let created_at_ms = engine.agent_tabs[crate::ids::TabIdRef::new("t2")]
            .created_at
            .timestamp_millis();
        let json = serde_json::to_value(&engine.spine().sessions[0]).expect("serialize");
        assert!(
            json.get("closing_tabs").is_none(),
            "nothing closing publishes no collection: {json}"
        );

        engine.close_tab("s1", "t2").expect("close t2");

        let view = engine.session_view("s1").expect("the agent");
        let open: Vec<&str> = view.tabs.iter().map(|t| t.id.as_str()).collect();
        assert_eq!(open, vec!["s1-slot", "t3"]);
        assert_eq!(
            view.closing_tabs,
            vec![ClosingTabView {
                id: "t2".to_string(),
                provider: "claude".to_string(),
                label,
                created_at_ms,
                open_tabs_before: 1,
            }]
        );
        assert_eq!(engine.spine().sessions[0].closing_tabs, view.closing_tabs);

        reap_every_close(&mut engine);
        assert_eq!(
            engine.session_view("s1").unwrap().closing_tabs,
            Vec::<ClosingTabView>::new()
        );
    }

    #[test]
    fn companion_terminals_are_projected_onto_their_session() {
        let (mut engine, _tmp) = test_engine();

        let worktree = tempfile::tempdir().expect("worktree dir");
        engine.projects.push(sample_project(
            "p1",
            worktree.path().to_string_lossy().as_ref(),
        ));
        let mut session = sample_session("s1", "p1", "feature");
        session
            .workspace
            .as_managed_mut()
            .expect("managed test session")
            .worktree_path = worktree.path().to_string_lossy().to_string();
        engine.sessions.push(session);
        engine.config.terminal.command = "cat".to_string();
        engine.config.terminal.args = vec![];

        let (terminal_id, label) = engine
            .create_companion_terminal("s1", 24, 80)
            .expect("create companion terminal");

        let vm = engine.spine();
        let terminals = &vm.terminals;
        assert_eq!(terminals.len(), 1);
        assert_eq!(
            terminals[0].owner,
            TerminalOwnerView::Session {
                session_id: "s1".to_string()
            }
        );
        assert_eq!(terminals[0].id, terminal_id);
        assert_eq!(terminals[0].label, label);
        // A freshly-created terminal has no foreground command yet.
        assert_eq!(terminals[0].foreground_cmd, None);
    }

    #[test]
    fn spine_tags_a_project_terminal_with_its_project_owner() {
        let (mut engine, _tmp) = test_engine();

        let repo = tempfile::tempdir().expect("project dir");
        engine
            .projects
            .push(sample_project("p1", repo.path().to_string_lossy().as_ref()));
        let mut session = sample_session("s1", "p1", "feature");
        session
            .workspace
            .as_managed_mut()
            .expect("managed test session")
            .worktree_path = repo.path().to_string_lossy().to_string();
        engine.sessions.push(session);
        engine.config.terminal.command = "cat".to_string();
        engine.config.terminal.args = vec![];

        let (terminal_id, label) = engine
            .create_project_terminal("p1", 24, 80)
            .expect("create project terminal");

        let vm = engine.spine();
        // The one flat collection carries it, tagged with the PROJECT owner. It
        // is the tag, not which collection it arrived in, that says who owns it.
        assert_eq!(vm.terminals.len(), 1);
        assert_eq!(vm.terminals[0].id, terminal_id);
        assert_eq!(vm.terminals[0].label, label);
        assert_eq!(
            vm.terminals[0].owner,
            TerminalOwnerView::Project {
                project_id: "p1".to_string()
            },
            "a project terminal must never be tagged onto a session"
        );
    }

    /// The test that catches the silent-omission class of bug this shape exists
    /// to remove: EVERY terminal of EVERY owner kind reaches the client, in one
    /// collection, each carrying its own owner, in `sort_order` order.
    #[test]
    fn spine_terminals_carry_every_terminal_of_every_owner_kind() {
        let (mut engine, _worktree) = engine_with_spawnable_terminals();

        let (session_terminal, _) = engine
            .create_companion_terminal("s1", 24, 80)
            .expect("session terminal");
        let (project_terminal, _) = engine
            .create_project_terminal("p1", 24, 80)
            .expect("project terminal");
        let (standalone_terminal, _) = engine
            .create_standalone_terminal(24, 80)
            .expect("standalone terminal");

        let vm = engine.spine();
        let ids: Vec<&str> = vm.terminals.iter().map(|t| t.id.as_str()).collect();
        assert_eq!(
            ids,
            vec![
                session_terminal.as_str(),
                project_terminal.as_str(),
                standalone_terminal.as_str()
            ],
            "every owner kind appears, in spawn (sort_order) order"
        );
        let owners: Vec<&TerminalOwnerView> = vm.terminals.iter().map(|t| &t.owner).collect();
        assert_eq!(
            owners,
            vec![
                &TerminalOwnerView::Session {
                    session_id: "s1".to_string()
                },
                &TerminalOwnerView::Project {
                    project_id: "p1".to_string()
                },
                &TerminalOwnerView::Standalone {
                    cwd_label: crate::home_path::shorten_home(
                        &crate::home_path::standalone_terminal_dir()
                    )
                },
            ]
        );
    }

    /// The owner is a TAGGED union on the wire, so the client can switch on it.
    #[test]
    fn terminal_owner_serializes_with_a_kind_tag() {
        let session = serde_json::to_value(TerminalOwnerView::Session {
            session_id: "s1".to_string(),
        })
        .expect("serialize");
        assert_eq!(
            session,
            serde_json::json!({ "kind": "session", "session_id": "s1" })
        );
        let project = serde_json::to_value(TerminalOwnerView::Project {
            project_id: "p1".to_string(),
        })
        .expect("serialize");
        assert_eq!(
            project,
            serde_json::json!({ "kind": "project", "project_id": "p1" })
        );
        // The standalone tag carries no id (there is no owner) and instead
        // carries the thing its row names it by: the `~`-shortened directory.
        let standalone = serde_json::to_value(TerminalOwnerView::Standalone {
            cwd_label: "~/code".to_string(),
        })
        .expect("serialize");
        assert_eq!(
            standalone,
            serde_json::json!({ "kind": "standalone", "cwd_label": "~/code" })
        );
    }

    #[test]
    fn terminal_foreground_cmd_is_projected_verbatim() {
        let (mut engine, _tmp) = test_engine();

        let worktree = tempfile::tempdir().expect("worktree dir");
        engine.projects.push(sample_project(
            "p1",
            worktree.path().to_string_lossy().as_ref(),
        ));
        let mut session = sample_session("s1", "p1", "feature");
        session
            .workspace
            .as_managed_mut()
            .expect("managed test session")
            .worktree_path = worktree.path().to_string_lossy().to_string();
        engine.sessions.push(session);
        engine.config.terminal.command = "cat".to_string();
        engine.config.terminal.args = vec![];

        let (terminal_id, _label) = engine
            .create_companion_terminal("s1", 24, 80)
            .expect("create companion terminal");

        // Set the model field directly (the engine's wall-clock-throttled probe
        // is exercised separately; here we just prove the projection copies it).
        engine
            .companion_terminals
            .get_mut(&terminal_id)
            .expect("terminal exists")
            .foreground_cmd = Some("npm".to_string());

        let vm = engine.spine();
        assert_eq!(
            vm.terminals[0].foreground_cmd.as_deref(),
            Some("npm"),
            "a Some foreground_cmd must project verbatim"
        );

        engine
            .companion_terminals
            .get_mut(&terminal_id)
            .expect("terminal exists")
            .foreground_cmd = None;

        let vm = engine.spine();
        assert_eq!(
            vm.terminals[0].foreground_cmd, None,
            "a None foreground_cmd must project as null"
        );
    }

    #[test]
    fn session_without_provider_is_not_ready() {
        let (mut engine, _tmp) = test_engine();
        engine.projects.push(sample_project("p1", "/repo"));
        engine.sessions.push(sample_session("s1", "p1", "feature"));

        let vm = engine.spine();

        assert!(!vm.sessions[0].has_output);
    }

    #[test]
    fn running_provider_marks_session_ready() {
        use std::time::Duration;

        let (mut engine, _tmp) = test_engine();

        let worktree = tempfile::tempdir().expect("worktree dir");
        engine.projects.push(sample_project(
            "p1",
            worktree.path().to_string_lossy().as_ref(),
        ));
        let mut session = sample_session("s1", "p1", "feature");
        session
            .workspace
            .as_managed_mut()
            .expect("managed test session")
            .worktree_path = worktree.path().to_string_lossy().to_string();
        engine.sessions.push(session);

        // Spawn a real `cat` PTY as the session's provider. `cat` echoes input,
        // so writing to it guarantees the child emits output we can latch on.
        let client = crate::pty::PtyClient::spawn_with_env(
            "cat",
            &[],
            worktree.path(),
            24,
            80,
            engine.config.ui.agent_scrollback_lines,
            &[],
        )
        .expect("spawn cat provider");
        engine
            .providers
            .insert(crate::ids::TabId::new("s1-slot"), client);

        assert!(!engine.spine().sessions[0].has_output);

        engine
            .providers
            .get(TabIdRef::new("s1-slot"))
            .expect("provider exists")
            .write_bytes(b"hello\n")
            .expect("write to provider");

        // Poll for up to ~2s while the reader thread processes the echo.
        let mut became_ready = false;
        for _ in 0..40 {
            if engine.spine().sessions[0].has_output {
                became_ready = true;
                break;
            }
            std::thread::sleep(Duration::from_millis(50));
        }

        assert!(became_ready, "session should become ready after output");
    }

    #[test]
    fn global_env_is_projected() {
        let (mut engine, _tmp) = test_engine();
        engine
            .config
            .env
            .insert("FOO".to_string(), "bar".to_string());

        let boot = engine.bootstrap();

        assert_eq!(boot.global_env.get("FOO").map(String::as_str), Some("bar"));
    }

    #[test]
    fn randomize_agent_names_default_is_projected() {
        let (mut engine, _tmp) = test_engine();

        // Defaults to false out of the box.
        assert!(!engine.bootstrap().randomize_agent_names_by_default);

        engine.config.defaults.enable_randomized_pet_name_by_default = true;
        assert!(engine.bootstrap().randomize_agent_names_by_default);
    }

    #[test]
    fn agent_scrollback_lines_is_projected() {
        let (mut engine, _tmp) = test_engine();

        engine.config.ui.agent_scrollback_lines = 4242;
        assert_eq!(engine.bootstrap().agent_scrollback_lines, 4242);
    }

    #[test]
    fn status_clear_seconds_is_projected() {
        let (mut engine, _tmp) = test_engine();

        // Default ships at 6 seconds.
        assert_eq!(engine.bootstrap().status_clear_seconds, 6);

        engine.config.ui.status_clear_seconds = 0;
        assert_eq!(engine.bootstrap().status_clear_seconds, 0);

        engine.config.ui.status_clear_seconds = 42;
        assert_eq!(engine.bootstrap().status_clear_seconds, 42);
    }

    #[test]
    fn terminal_font_settings_are_projected() {
        let (mut engine, _tmp) = test_engine();

        // Defaults ship empty family / 14px.
        assert_eq!(engine.bootstrap().terminal_font_family, "");
        assert_eq!(engine.bootstrap().terminal_font_size, 14);

        engine.config.ui.terminal_font_family = "Fira Code".to_string();
        engine.config.ui.terminal_font_size = 18;
        let bootstrap = engine.bootstrap();
        assert_eq!(bootstrap.terminal_font_family, "Fira Code");
        assert_eq!(bootstrap.terminal_font_size, 18);
    }

    #[test]
    fn terminal_font_size_out_of_range_degrades_to_the_default_in_bootstrap() {
        let (mut engine, _tmp) = test_engine();
        engine.config.ui.terminal_font_size = 200;
        assert_eq!(engine.bootstrap().terminal_font_size, 14);
    }

    #[test]
    fn server_title_is_projected() {
        let (mut engine, _tmp) = test_engine();
        // Defaults flow through unchanged.
        assert_eq!(engine.bootstrap().title, "dux");
        // A configured instance name reaches the bootstrap view verbatim (the web
        // resolves empty/whitespace to "dux"; the projection itself is faithful).
        engine.config.server.title = "dux #1".to_string();
        assert_eq!(engine.bootstrap().title, "dux #1");
    }

    #[test]
    fn server_favicon_is_projected() {
        let (mut engine, _tmp) = test_engine();
        // Default is empty (the web treats that as "bundled logo").
        assert_eq!(engine.bootstrap().favicon, "");
        // A configured value reaches the bootstrap view verbatim; the web
        // interprets it (colour vs URL vs default).
        engine.config.server.favicon = "violet".to_string();
        assert_eq!(engine.bootstrap().favicon, "violet");
    }

    #[test]
    fn gh_available_reflects_integration_and_gh_status() {
        let (mut engine, _tmp) = test_engine();

        // Out of the box: integration off, gh status unknown -> unavailable.
        assert!(!engine.bootstrap().gh_available);

        // Integration on but gh not yet confirmed available -> still false.
        engine.github_integration_enabled = true;
        assert!(!engine.bootstrap().gh_available);

        // Integration on AND gh available -> true.
        engine.gh_status = crate::model::GhStatus::Available;
        assert!(engine.bootstrap().gh_available);

        // gh present but integration disabled -> false (the TUI gating).
        engine.github_integration_enabled = false;
        assert!(!engine.bootstrap().gh_available);
    }

    #[test]
    fn github_hosts_follow_the_policy_only_while_the_integration_is_on() {
        let (mut engine, _tmp) = test_engine();
        engine.set_github_host_policy(crate::gh::GithubHostPolicy::LegacyNameRule);
        assert_eq!(
            engine.bootstrap().github_hosts,
            crate::gh::GithubHosts::github_com_only()
        );
        engine.github_integration_enabled = true;
        assert_eq!(
            engine.bootstrap().github_hosts,
            crate::gh::GithubHosts::NameRule
        );
        assert_eq!(
            serde_json::to_value(crate::gh::GithubHosts::github_com_only()).unwrap(),
            serde_json::json!({"kind": "hosts", "hosts": []})
        );
    }

    #[test]
    fn available_providers_lists_configured_defaults_sorted() {
        let (engine, _tmp) = test_engine();

        let boot = engine.bootstrap();

        // A default Config configures the built-in providers.
        for provider in ["claude", "codex", "copilot", "opencode", "grok"] {
            assert!(
                boot.available_providers.iter().any(|p| p == provider),
                "available_providers should contain {provider}: {:?}",
                boot.available_providers
            );
        }
        let mut sorted = boot.available_providers.clone();
        sorted.sort();
        assert_eq!(boot.available_providers, sorted);
    }

    #[test]
    fn show_changes_pane_is_projected_from_config() {
        let (mut engine, _tmp) = test_engine();

        // Default ships visible.
        assert!(engine.bootstrap().show_changes_pane);

        engine.config.ui.show_changes_pane = false;
        assert!(!engine.bootstrap().show_changes_pane);
    }

    #[test]
    fn the_tailscale_mode_is_projected_as_its_canonical_name() {
        let (mut engine, _tmp) = test_engine();
        assert_eq!(engine.bootstrap().tailscale_mode, "auto");

        engine.config.server.tailscale = "  YES ".to_string();
        assert_eq!(
            engine.bootstrap().tailscale_mode,
            "yes",
            "the canonical name, not the raw text: a retyped value must not look \
             like a different mode to the row that renders it"
        );

        engine.config.server.tailscale = "maybe".to_string();
        assert_eq!(
            engine.bootstrap().tailscale_mode,
            "auto",
            "a value dux does not know projects as what the serve path degrades it to"
        );

        assert!(
            !engine.bootstrap().tailscale_forced_no,
            "the engine never knows about --no-tailscale; the serving process injects it"
        );
    }

    #[test]
    fn always_show_tab_strip_is_projected_from_config() {
        let (mut engine, _tmp) = test_engine();

        // Default ships off (strip shows only with 2+ tabs).
        assert!(!engine.bootstrap().always_show_tab_strip);

        engine.config.ui.always_show_tab_strip = true;
        assert!(engine.bootstrap().always_show_tab_strip);
    }

    #[test]
    fn nerd_font_icons_is_projected_from_config() {
        let (mut engine, _tmp) = test_engine();

        // Default ships off: the plain icon set.
        assert!(!engine.bootstrap().nerd_font_icons);

        engine.config.ui.nerd_font_icons = true;
        assert!(engine.bootstrap().nerd_font_icons);
    }

    #[test]
    fn tab_reaches_agent_is_projected_from_config() {
        let (mut engine, _tmp) = test_engine();

        // Default ships off: Tab keeps moving between panes.
        assert!(!engine.bootstrap().tab_reaches_agent);

        engine.config.ui.tab_reaches_agent = true;
        assert!(engine.bootstrap().tab_reaches_agent);
    }

    #[test]
    fn pr_banner_position_is_projected_from_config() {
        let (mut engine, _tmp) = test_engine();

        // The default config ships with the banner at the top.
        assert_eq!(engine.bootstrap().pr_banner_position, "top");

        // An explicit "bottom" preference projects verbatim so the web client can
        // mirror the TUI's placement.
        engine.config.ui.pr_banner_position = "bottom".to_string();
        assert_eq!(engine.bootstrap().pr_banner_position, "bottom");
    }

    #[test]
    fn agent_sort_is_projected_from_config() {
        let (mut engine, _tmp) = test_engine();

        // Default is "active" so a fresh client sorts working agents to the top.
        assert_eq!(engine.bootstrap().agent_sort, "active");

        // A persisted mode projects verbatim so every client's sort control agrees
        // and a saved manual order stays visible across restarts.
        engine.config.ui.agent_sort = "manual".to_string();
        assert_eq!(engine.bootstrap().agent_sort, "manual");
    }

    #[test]
    fn attention_indicator_is_projected_from_config() {
        let (mut engine, _tmp) = test_engine();

        // Default ships on.
        assert!(engine.bootstrap().attention_indicator);

        engine.config.ui.attention_indicator = false;
        assert!(!engine.bootstrap().attention_indicator);
    }

    #[test]
    fn attention_on_bell_is_projected_from_config() {
        let (mut engine, _tmp) = test_engine();

        assert!(engine.bootstrap().attention_on_bell);

        engine.config.ui.attention_on_bell = false;
        assert!(!engine.bootstrap().attention_on_bell);
    }

    #[test]
    fn compose_bar_is_projected_from_config() {
        let (mut engine, _tmp) = test_engine();

        assert_eq!(engine.bootstrap().compose_bar, "auto");

        engine.config.ui.compose_bar = "never".to_string();
        assert_eq!(engine.bootstrap().compose_bar, "never");

        engine.config.ui.compose_bar = "always".to_string();
        assert_eq!(engine.bootstrap().compose_bar, "always");
    }

    #[test]
    fn extended_keys_is_projected_from_config() {
        let (mut engine, _tmp) = test_engine();

        assert_eq!(engine.bootstrap().extended_keys, "auto");

        engine.config.ui.extended_keys = "off".to_string();
        assert_eq!(engine.bootstrap().extended_keys, "off");

        engine.config.ui.extended_keys = " ON ".to_string();
        assert_eq!(engine.bootstrap().extended_keys, "on");

        engine.config.ui.extended_keys = "kitty".to_string();
        assert_eq!(engine.bootstrap().extended_keys, "auto");
    }

    #[test]
    fn compose_bar_projection_normalizes_an_unknown_mode() {
        let (mut engine, _tmp) = test_engine();

        engine.config.ui.compose_bar = "sometimes".to_string();
        assert_eq!(engine.bootstrap().compose_bar, "auto");
    }

    #[test]
    fn the_accessory_bar_preference_is_projected_from_config() {
        let (mut engine, _tmp) = test_engine();

        assert!(engine.bootstrap().mobile_accessory_bar);

        engine.config.ui.mobile_accessory_bar = false;
        assert!(!engine.bootstrap().mobile_accessory_bar);
    }

    #[test]
    fn the_upload_gitignore_choice_is_projected_from_config() {
        // The web's Preferences dialog reads every row's current value off the
        // bootstrap document, so a row with no field here can only ever show
        // its documented default and would silently misreport a user who had
        // turned it off in `config.toml`.
        let (mut engine, _tmp) = test_engine();

        assert!(engine.bootstrap().upload_write_gitignore);

        engine.config.ui.upload_write_gitignore = false;
        assert!(!engine.bootstrap().upload_write_gitignore);
    }

    #[test]
    fn auto_reopen_agents_is_projected_from_config() {
        let (mut engine, _tmp) = test_engine();

        assert!(!engine.bootstrap().auto_reopen_agents);

        engine.config.ui.auto_reopen_agents = true;
        assert!(engine.bootstrap().auto_reopen_agents);
    }

    #[test]
    fn global_default_provider_is_projected_from_config() {
        let (mut engine, _tmp) = test_engine();

        assert_eq!(engine.bootstrap().global_default_provider, "claude");

        engine.config.defaults.provider = "codex".to_string();
        assert_eq!(engine.bootstrap().global_default_provider, "codex");
    }

    #[test]
    fn the_file_drop_size_cap_is_projected_so_the_browser_can_hide_a_disabled_feature() {
        // Zero is documented as switching file drop OFF, and the server refuses
        // every upload when it is. Without the value in the bootstrap document
        // the browser had no way to know: it still advertised a drop target,
        // still accepted the drop, and only then collected a refusal per file.
        // The server's refusal stays the enforcement; this is what lets a
        // disabled feature offer nothing.
        let (mut engine, _tmp) = test_engine();
        assert_eq!(
            engine.bootstrap().file_drop_max_bytes,
            crate::config::DEFAULT_FILE_DROP_MAX_BYTES
        );
        engine.config.server.file_drop_max_bytes = 0;
        assert_eq!(engine.bootstrap().file_drop_max_bytes, 0);
        engine.config.server.file_drop_max_bytes = 4242;
        assert_eq!(engine.bootstrap().file_drop_max_bytes, 4242);
    }

    #[test]
    fn the_long_paste_threshold_is_projected_already_normalized() {
        // The browser acts on this number without re-checking it, so an
        // out-of-range value must be corrected before it leaves. `set_settings`
        // and the raw config editor can both put one in memory without going
        // back through `load_config`, which is the only other place that
        // corrects it.
        let (mut engine, _tmp) = test_engine();
        assert_eq!(
            engine.bootstrap().upload_pasted_text_chars,
            crate::config::DEFAULT_UPLOAD_PASTED_TEXT_CHARS
        );
        // Zero is the off switch and survives untouched.
        engine.config.ui.upload_pasted_text_chars = 0;
        assert_eq!(engine.bootstrap().upload_pasted_text_chars, 0);
        // A value that would turn every prompt into a file is clamped up.
        engine.config.ui.upload_pasted_text_chars = 4;
        assert_eq!(
            engine.bootstrap().upload_pasted_text_chars,
            crate::config::MIN_UPLOAD_PASTED_TEXT_CHARS
        );
        engine.config.ui.upload_pasted_text_chars = 2_500;
        assert_eq!(engine.bootstrap().upload_pasted_text_chars, 2_500);
    }

    /// One launched entry, spelled out rather than defaulted, so a test that
    /// cares about the command says so and a test that cares about the form says
    /// so.
    fn launched(
        provider: &str,
        form: crate::config::WebDragDropPaste,
        command_name: &str,
    ) -> crate::engine::LaunchedDropPaste {
        crate::engine::LaunchedDropPaste {
            provider: provider.to_string(),
            form,
            command_name: command_name.to_string(),
        }
    }

    /// A session with an extra tab, both of which the spine will project.
    fn engine_with_two_tabs() -> (Engine, crate::test_scratch::ScratchDir) {
        let (mut engine, tmp) = test_engine();
        engine.sessions.push(sample_session("s1", "p1", "feat/x"));
        engine.agent_tabs.insert(
            TabId::new("tab-b"),
            crate::model::AgentTab {
                id: "tab-b".to_string(),
                session_id: "s1".to_string(),
                provider: ProviderKind::new("codex"),
                sort_order: 1,
                created_at: chrono::Utc::now(),
            },
        );
        (engine, tmp)
    }

    fn tab_drop_paste(engine: &Engine, tab_id: &str) -> Option<DropPasteView> {
        engine
            .session_view("s1")
            .expect("session projects")
            .tabs
            .into_iter()
            .find(|t| t.id == tab_id)
            .expect("tab projects")
            .drop_paste
    }

    #[test]
    fn the_spine_answers_per_tab_when_two_tabs_of_one_provider_launched_differently() {
        // THE CASE A PROVIDER-KEYED MAP CANNOT ANSWER. Launch a tab under
        // `codex`, edit `[providers.codex] web_dragdrop_paste`, launch a second
        // tab. Both processes are live, both report the provider name `codex`,
        // and they need DIFFERENT forms. A map keyed by provider name has one
        // slot for two answers, so whichever entry won gave one of the two panes
        // the wrong form, and which one won depended on `HashMap` iteration
        // order: nondeterministic, and wrong either way.
        //
        // So the launched profile is published per TAB, on the tab the browser
        // already has when a file lands on a pane.
        let (mut engine, _tmp) = engine_with_two_tabs();
        engine.launched_drop_paste.insert(
            TabId::new("s1-slot"),
            launched(
                "codex",
                crate::config::WebDragDropPaste::SingleQuoted,
                "codex",
            ),
        );
        engine.launched_drop_paste.insert(
            TabId::new("tab-b"),
            launched(
                "codex",
                crate::config::WebDragDropPaste::BackslashEscaped,
                "codex",
            ),
        );
        assert_eq!(
            tab_drop_paste(&engine, "s1-slot").map(|d| d.form),
            Some("single_quoted".to_string()),
            "each live tab keeps the form its own process launched with"
        );
        assert_eq!(
            tab_drop_paste(&engine, "tab-b").map(|d| d.form),
            Some("backslash_escaped".to_string()),
            "...including a sibling tab of the same provider that launched later"
        );
    }

    /// The failure verdict reaches the browser per tab, uniformly: the data
    /// carries no notion of which tab is in the session slot, because the rule
    /// that reads it is the surface's, not the engine's.
    #[test]
    fn a_tabs_failed_run_is_published_per_tab() {
        let (mut engine, _tmp) = engine_with_two_tabs();
        let failed = |engine: &Engine, tab_id: &str| {
            engine
                .session_view("s1")
                .expect("session projects")
                .tabs
                .into_iter()
                .find(|t| t.id == tab_id)
                .expect("tab projects")
                .last_run_failed
        };
        assert!(!failed(&engine, "s1-slot"));
        assert!(!failed(&engine, "tab-b"));

        engine.mark_tab_run_failed(
            TabIdRef::new("s1-slot"),
            crate::tab_verdict::TabRunEnding::ExitedWithStatus { status: 1 },
            Vec::new(),
        );
        assert!(failed(&engine, "s1-slot"));
        assert!(
            !failed(&engine, "tab-b"),
            "one tab's bad run says nothing about its siblings"
        );

        engine.clear_tab_run_failure(TabIdRef::new("s1-slot"));
        assert!(!failed(&engine, "s1-slot"));
    }

    /// The VERDICT rides out with the flag, and the two can never disagree:
    /// `last_run_failed` is true exactly when a verdict is published.
    #[test]
    fn a_tabs_verdict_is_published_beside_the_flag() {
        let (mut engine, _tmp) = engine_with_two_tabs();
        let tab = |engine: &Engine, tab_id: &str| {
            engine
                .session_view("s1")
                .expect("session projects")
                .tabs
                .into_iter()
                .find(|t| t.id == tab_id)
                .expect("tab projects")
        };

        let clean = tab(&engine, "s1-slot");
        assert!(!clean.last_run_failed);
        assert!(
            clean.last_run_verdict.is_none(),
            "no verdict without a failure"
        );

        engine.mark_tab_run_failed(
            TabIdRef::new("s1-slot"),
            crate::tab_verdict::TabRunEnding::ExitedWithStatus { status: 1 },
            vec!["thread already has an active writer".to_string()],
        );
        let failed = tab(&engine, "s1-slot");
        assert!(failed.last_run_failed);
        let verdict = failed.last_run_verdict.expect("the verdict is published");
        assert_eq!(verdict.ending, "exited");
        assert_eq!(verdict.status, Some(1));
        assert_eq!(verdict.error, None);
        assert_eq!(
            verdict.excerpt,
            vec!["thread already has an active writer".to_string()],
            "the last lines are what turn \"something went wrong\" into a diagnosis"
        );

        assert!(
            tab(&engine, "tab-b").last_run_verdict.is_none(),
            "one tab's verdict says nothing about its siblings"
        );

        engine.clear_tab_run_failure(TabIdRef::new("s1-slot"));
        let cleared = tab(&engine, "s1-slot");
        assert!(!cleared.last_run_failed);
        assert!(cleared.last_run_verdict.is_none());
    }

    /// A verdict nothing touches publishes the same spine on every rebuild, so
    /// an idle workspace with a dormant failed tab sends browsers nothing new as
    /// its age grows.
    #[test]
    fn a_verdicts_spine_is_the_same_on_every_rebuild() {
        let (mut engine, _tmp) = engine_with_two_tabs();
        engine.mark_tab_run_failed(
            TabIdRef::new("s1-slot"),
            crate::tab_verdict::TabRunEnding::ExitedWithStatus { status: 1 },
            Vec::new(),
        );
        let before = serde_json::to_string(&engine.spine()).expect("the spine serializes");
        std::thread::sleep(std::time::Duration::from_millis(1100));
        let after = serde_json::to_string(&engine.spine()).expect("the spine serializes");
        assert_eq!(before, after);
    }

    /// A failed LAUNCH publishes the spawn error rather than a status, and the
    /// wire kind is the one the browser switches on.
    #[test]
    fn a_failed_launchs_verdict_publishes_its_error() {
        let (mut engine, _tmp) = engine_with_two_tabs();
        engine.mark_tab_run_failed(
            TabIdRef::new("s1-slot"),
            crate::tab_verdict::TabRunEnding::LaunchFailed {
                error: "no such file or directory".to_string(),
            },
            Vec::new(),
        );
        let verdict = engine
            .session_view("s1")
            .expect("session projects")
            .tabs
            .into_iter()
            .find(|t| t.id == "s1-slot")
            .expect("tab projects")
            .last_run_verdict
            .expect("the verdict is published");
        assert_eq!(verdict.ending, "launch_failed");
        assert_eq!(verdict.status, None);
        assert_eq!(verdict.error.as_deref(), Some("no such file or directory"));
        assert_eq!(verdict.excerpt, Vec::<String>::new());
    }

    #[test]
    fn a_tabs_launched_profile_appears_and_retires_with_its_process() {
        // WHY IT RIDES THE SPINE. The entry appears when a process launches and
        // goes when it is torn down, and the spine is what a launch and a
        // termination refresh. On the bootstrap document (refreshed only by
        // `config.changed`) the browser's copy went stale for the whole life of
        // a process: a client that had refetched config before a relaunch kept
        // resolving the OLD entry.
        let (mut engine, _tmp) = engine_with_two_tabs();
        assert_eq!(
            tab_drop_paste(&engine, "s1-slot"),
            None,
            "a tab with no live process has no launched profile"
        );
        engine.launched_drop_paste.insert(
            TabId::new("s1-slot"),
            launched(
                "codex",
                crate::config::WebDragDropPaste::SingleQuoted,
                "codex",
            ),
        );
        assert_eq!(
            tab_drop_paste(&engine, "s1-slot").map(|d| d.form),
            Some("single_quoted".to_string()),
            "a launch publishes it on the same spine the launch refreshes"
        );
        engine.clear_tab_runtime(TabIdRef::new("s1-slot"));
        assert_eq!(
            tab_drop_paste(&engine, "s1-slot"),
            None,
            "and a termination retires it on that same spine"
        );
    }

    #[test]
    fn a_live_tab_keeps_its_profile_after_its_provider_block_is_renamed() {
        // A user renames or deletes a `[providers.<name>]` block while a tab is
        // still running that provider. The tab's own `provider` string does not
        // change (it is what actually launched), so a browser looking that name
        // up in the config-derived map finds nothing and falls back to the
        // default: a live codex tab would start receiving unquoted paths
        // mid-session, which is precisely the case codex silently ignores.
        //
        // The launched profile is therefore kept with the PROCESS. The
        // alternative was to refuse the rename, and a config file the user edits
        // in their own editor cannot be refused.
        let (mut engine, _tmp) = engine_with_two_tabs();
        engine.launched_drop_paste.insert(
            TabId::new("s1-slot"),
            launched(
                "codex-nightly",
                crate::config::WebDragDropPaste::SingleQuoted,
                "codex",
            ),
        );
        assert_eq!(
            tab_drop_paste(&engine, "s1-slot").map(|d| d.form),
            Some("single_quoted".to_string()),
            "a live process keeps what it launched with, even once config no \
             longer names its provider"
        );
        // And it is NOT smuggled into the config-derived map, which stays a
        // plain projection of config. Two different questions, two different
        // places.
        assert!(
            !engine
                .bootstrap()
                .provider_drop_paste
                .contains_key("codex-nightly"),
            "the provider map answers for CONFIG, never for a live process"
        );
    }

    #[test]
    fn bootstrap_provider_map_is_purely_config_derived() {
        // The provider map is the fallback for a pane with no live process, so
        // it must always report what config says right now rather than what
        // some process started with.
        let (mut engine, _tmp) = test_engine();
        engine.launched_drop_paste.insert(
            TabId::new("s2"),
            launched(
                "claude",
                crate::config::WebDragDropPaste::BackslashEscaped,
                "claude",
            ),
        );
        let forms = engine.bootstrap().provider_drop_paste;
        assert_eq!(
            forms.get("claude").map(|d| d.form.as_str()),
            Some("bare"),
            "config is what the provider map reports"
        );
    }

    #[test]
    fn a_provider_is_published_by_the_command_it_runs_not_by_its_block_name() {
        // The browser's measured per-CLI paste-length table is keyed by the CLI,
        // and the only thing in a provider block that names the CLI is its
        // `command`. Keyed by the BLOCK NAME (which it was) it answered for the
        // wrong tool in both directions: a real Codex under an alias got no
        // limit and was handed oversized paths it silently ignores, and an
        // unrelated CLI merely NAMED codex had valid long paths withheld.
        let (mut engine, _tmp) = test_engine();
        engine.config.providers.commands.insert(
            "myagent".to_string(),
            crate::config::ProviderCommandConfig {
                command: "/usr/local/bin/codex".to_string(),
                args: Vec::new(),
                resume_args: None,
                resume_wait_timeout_ms: None,
                install_hint: None,
                forward_scroll: crate::config::ScrollForwarding::Auto,
                web_dragdrop_paste: None,
                cli: None,
                track_conversations: None,
                track_status: None,
                approval_hook: None,
            },
        );
        engine.config.providers.commands.insert(
            "codex".to_string(),
            crate::config::ProviderCommandConfig {
                command: "something-else".to_string(),
                args: Vec::new(),
                resume_args: None,
                resume_wait_timeout_ms: None,
                install_hint: None,
                forward_scroll: crate::config::ScrollForwarding::Auto,
                web_dragdrop_paste: None,
                cli: None,
                track_conversations: None,
                track_status: None,
                approval_hook: None,
            },
        );
        let forms = engine.bootstrap().provider_drop_paste;
        assert_eq!(
            forms.get("myagent").map(|d| d.command_name.as_str()),
            Some("codex"),
            "an aliased block running codex is published as codex, by file name"
        );
        assert_eq!(
            forms.get("codex").map(|d| d.command_name.as_str()),
            Some("something-else"),
            "a block merely NAMED codex is published as whatever it runs"
        );
        assert_eq!(
            forms.get("myagent").and_then(|d| d.char_limit),
            Some(1000),
            "the paste limit follows the command's file name"
        );
        assert_eq!(forms.get("codex").and_then(|d| d.char_limit), None);
    }

    /// `capabilities.passthrough` governs what an agent forwards OUTWARD, and on
    /// the web the only such thing is the OSC 52 clipboard write. It is resolved
    /// here, into the published clipboard mode, so the browser reads one answer
    /// rather than combining two. It deliberately does NOT reach browser desktop
    /// notifications: `web_notifications` is the only switch for those.
    #[test]
    fn bootstrap_master_passthrough_off_seals_the_clipboard_only() {
        let (mut engine, _tmp) = test_engine();
        engine.config.capabilities.passthrough = false;
        engine.config.capabilities.clipboard_passthrough = "always".to_string();
        engine.config.capabilities.web_notifications = true;

        let b = engine.bootstrap();
        assert_eq!(
            b.clipboard_passthrough, "off",
            "master off must normalize the clipboard mode to off"
        );
        assert!(
            b.web_notifications,
            "passthrough must not silence browser notifications; web_notifications owns those"
        );
    }

    /// The operator-facing case for the other switch: turning notifications off
    /// suppresses them whatever `passthrough` says.
    #[test]
    fn bootstrap_web_notifications_off_is_independent_of_passthrough() {
        let (mut engine, _tmp) = test_engine();
        engine.config.capabilities.passthrough = true;
        engine.config.capabilities.web_notifications = false;

        let b = engine.bootstrap();
        assert!(!b.web_notifications);
    }

    #[test]
    fn bootstrap_master_passthrough_on_keeps_the_configured_clipboard_mode() {
        let (mut engine, _tmp) = test_engine();
        engine.config.capabilities.passthrough = true;
        engine.config.capabilities.clipboard_passthrough = "always".to_string();

        let b = engine.bootstrap();
        assert_eq!(b.clipboard_passthrough, "always");
    }

    /// The resolved clipboard mode is the ONLY thing the master switch publishes
    /// to the browser. A second raw `passthrough` field would be a value the
    /// client had to combine, and the only web consumer already has its answer.
    #[test]
    fn bootstrap_does_not_publish_the_raw_master_switch() {
        let (engine, _tmp) = test_engine();
        let v = serde_json::to_value(engine.bootstrap()).expect("serialize");
        let obj = v.as_object().expect("object");
        assert!(
            !obj.contains_key("passthrough"),
            "the master switch is resolved into clipboard_passthrough, not published raw"
        );
    }

    #[test]
    fn bootstrap_serializes_to_json_with_expected_fields() {
        let (engine, _tmp) = test_engine();
        let json = serde_json::to_string(&engine.bootstrap()).expect("serialize");
        for field in [
            "available_providers",
            "provider_warnings",
            "provider_notes",
            "provider_drop_paste",
            "macros",
            "welcome_tips",
            "dux_version",
            "randomize_agent_names_by_default",
            "gh_available",
            "github_integration",
            "github_hosts",
            "copy_on_select",
            "terminal_font_family",
            "terminal_font_size",
            "compose_bar",
            "mobile_accessory_bar",
            "upload_write_gitignore",
            "upload_pasted_text_chars",
            "auto_reopen_agents",
            "attention_grace_seconds",
            "hint_toast_limit",
            "web_notifications",
            "hyperlinks",
            "clipboard_passthrough",
            "pr_banner_position",
            "hide_finished_pull_requests",
            "agent_scrollback_lines",
            "show_changes_pane",
            "global_env",
            "title",
            "favicon",
            "status_clear_seconds",
            "always_show_tab_strip",
            "tab_reaches_agent",
            "nerd_font_icons",
            "extended_keys",
            "attention_indicator",
            "attention_on_bell",
            "global_default_provider",
            "providers_version",
            "welcome_screen",
            "website_url",
            "pending_first_load",
            "disable_automated_welcome_screen",
            "disable_release_notes",
            "file_drop_max_bytes",
            "tailscale_mode",
            "tailscale_forced_no",
            "replay_wait_seconds",
            "reconnect_backoff_cap_seconds",
            "heartbeat_seconds",
            "heartbeat_deadline_seconds",
            "reconnect_attempts",
            "reconnect_attempt_timeout_seconds",
            "changes_request_timeout_seconds",
            "new_agent_request_timeout_seconds",
        ] {
            assert!(
                json.contains(&format!("\"{field}\"")),
                "bootstrap JSON must carry {field}: {json}"
            );
        }
    }

    /// The reconnect timings and the retry budget are projected verbatim from
    /// `[server]`.
    ///
    /// Nothing in the server reads them: they exist for the BROWSER's attach
    /// state machine, which can only learn them through this document. A config
    /// reload refetches the bootstrap, so editing the file retimes every open
    /// tab with no restart.
    #[test]
    fn bootstrap_projects_the_reconnect_timings_from_server_config() {
        let (mut engine, _tmp) = test_engine();
        let b = engine.bootstrap();
        assert_eq!(
            b.replay_wait_seconds,
            crate::config::DEFAULT_REPLAY_WAIT_SECONDS
        );
        assert_eq!(
            b.reconnect_backoff_cap_seconds,
            crate::config::DEFAULT_RECONNECT_BACKOFF_CAP_SECONDS
        );
        assert_eq!(
            b.heartbeat_seconds,
            crate::config::DEFAULT_HEARTBEAT_SECONDS
        );
        assert_eq!(
            b.heartbeat_deadline_seconds,
            crate::config::DEFAULT_HEARTBEAT_DEADLINE_SECONDS
        );
        assert_eq!(
            b.reconnect_attempts,
            crate::config::DEFAULT_RECONNECT_ATTEMPTS
        );
        assert_eq!(
            b.reconnect_attempt_timeout_seconds,
            crate::config::DEFAULT_RECONNECT_ATTEMPT_TIMEOUT_SECONDS
        );

        engine.config.server.replay_wait_seconds = 3;
        engine.config.server.reconnect_backoff_cap_seconds = 4;
        engine.config.server.heartbeat_seconds = 5;
        engine.config.server.heartbeat_deadline_seconds = 6;
        let b = engine.bootstrap();
        assert_eq!(b.replay_wait_seconds, 3);
        assert_eq!(b.reconnect_backoff_cap_seconds, 4);
        assert_eq!(b.heartbeat_seconds, 5);
        assert_eq!(b.heartbeat_deadline_seconds, 6);

        engine.config.server.reconnect_attempts = 7;
        engine.config.server.reconnect_attempt_timeout_seconds = 8;
        let b = engine.bootstrap();
        assert_eq!(b.reconnect_attempts, 7);
        assert_eq!(b.reconnect_attempt_timeout_seconds, 8);
    }

    /// The changed-files request deadline is the browser's too, and reaches it
    /// the same way, so a reload retimes the Changes pane with no restart.
    #[test]
    fn bootstrap_projects_the_changes_request_deadline_from_server_config() {
        let (mut engine, _tmp) = test_engine();
        assert_eq!(
            engine.bootstrap().changes_request_timeout_seconds,
            crate::config::DEFAULT_CHANGES_REQUEST_TIMEOUT_SECONDS
        );
        engine.config.server.changes_request_timeout_seconds = 9;
        assert_eq!(engine.bootstrap().changes_request_timeout_seconds, 9);
    }

    /// The New agent form's wait for the server's first answer reaches the
    /// browser the same way.
    #[test]
    fn bootstrap_projects_the_new_agent_request_deadline_from_server_config() {
        let (mut engine, _tmp) = test_engine();
        assert_eq!(engine.bootstrap().new_agent_request_timeout_seconds, 30);
        engine.config.server.new_agent_request_timeout_seconds = 9;
        assert_eq!(engine.bootstrap().new_agent_request_timeout_seconds, 9);
    }

    #[test]
    fn the_welcome_screen_content_is_projected_from_core_and_names_the_config_path() {
        // The web renders the SAME prose the TUI does; core owns the copy, and
        // the last paragraph interpolates this machine's config path. Projected
        // unconditionally (not only when the welcome is pending) because the app
        // menu can open the screen on demand at any time.
        let (engine, _tmp) = test_engine();
        let b = engine.bootstrap();
        assert_eq!(b.welcome_screen.tagline, crate::welcome_screen::TAGLINE);
        assert_eq!(b.welcome_screen.steps.len(), 3);
        assert_eq!(b.welcome_screen.steps[0].number, 1);
        assert_eq!(b.welcome_screen.steps[0].title, "Add a project");
        let joined = b.welcome_screen.paragraphs.join(" ");
        assert!(
            joined.contains(&engine.paths.config_path.display().to_string()),
            "the resolved config path must be projected verbatim: {joined}"
        );
    }

    #[test]
    fn the_website_url_is_projected_from_the_one_url_home() {
        // The welcome screen's secondary button links here. Projected rather
        // than hardcoded in the client so the two surfaces cannot disagree.
        let (engine, _tmp) = test_engine();
        assert_eq!(engine.bootstrap().website_url, crate::urls::WEBSITE);
    }

    #[test]
    fn no_screen_is_pending_in_the_bare_projection() {
        // The pending first-load screen is NOT engine state: the web server
        // computes the plan once at startup, holds it in memory, and injects it
        // into this document per request. The projection always says `None` so
        // the field's absence is never mistaken for "the engine decided no".
        let (engine, _tmp) = test_engine();
        assert!(engine.bootstrap().pending_first_load.is_none());
    }

    #[test]
    fn the_two_first_load_disable_flags_are_projected_from_config() {
        let (mut engine, _tmp) = test_engine();
        let b = engine.bootstrap();
        assert!(!b.disable_automated_welcome_screen);
        assert!(!b.disable_release_notes);

        engine.config.ui.disable_automated_welcome_screen = true;
        engine.config.ui.disable_release_notes = true;
        let b = engine.bootstrap();
        assert!(b.disable_automated_welcome_screen);
        assert!(b.disable_release_notes);
    }

    #[test]
    fn a_pending_screen_serializes_with_its_screen_name_and_notes() {
        // The wire shape the web client branches on: a screen name plus the
        // notes, present only for the what's-new screen.
        let welcome = PendingFirstLoadView::welcome();
        let json = serde_json::to_string(&welcome).expect("serialize");
        assert!(json.contains("\"screen\":\"welcome\""), "{json}");
        assert!(json.contains("\"notes\":null"), "{json}");

        let notes = crate::release_notes::ReleaseNotes {
            version: "v0.7.0".to_string(),
            headline: "Louder failures".to_string(),
            ..Default::default()
        };
        let whats_new = PendingFirstLoadView::whats_new(notes);
        let json = serde_json::to_string(&whats_new).expect("serialize");
        assert!(json.contains("\"screen\":\"whats_new\""), "{json}");
        assert!(json.contains("\"version\":\"v0.7.0\""), "{json}");
        assert!(json.contains("Louder failures"), "{json}");
    }

    #[test]
    fn spine_serializes_to_json() {
        let (mut engine, _tmp) = test_engine();
        engine.projects.push(sample_project("p1", "/repo"));
        let vm = engine.spine();
        let json = serde_json::to_string(&vm).expect("serialize");
        assert!(json.contains("\"id\":\"p1\""), "json: {json}");
        assert!(
            json.contains("\"branch_status\":\"leading\""),
            "json: {json}"
        );
    }
}
