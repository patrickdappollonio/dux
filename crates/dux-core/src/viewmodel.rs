//! Serializable projection of `Engine` state for web clients. Selection, focus,
//! and scroll position are intentionally excluded: those are client-side state
//! under the independent-navigation model. This is a one-way `core -> client`
//! view; it never deserializes.

use serde::Serialize;

use std::collections::BTreeMap;

use crate::config_effective::effective_new_agent_request_timeout_seconds;
use crate::engine::Engine;
use crate::ids::TabIdRef;
use crate::model::{AgentSession, Project, ProjectBranchStatus, ProviderKind};
use crate::worker::{ResourceKind, ResourceStats};

/// The projects/sessions/sidebar "spine" a web client reads via
/// `GET /api/v1/workspace` (and the thin per-resource reads
/// `GET /api/v1/projects`, `GET /api/v1/sessions`, `GET /api/v1/sessions/:id`).
///
/// The whole-document read is normally made once, at boot: the web layer serves
/// it from a cached serialization that it also pushes to every connected client
/// over `/ws/events` whenever it is rebuilt, carrying a revision so a client can
/// order what it fetched against what it was pushed. The coarse
/// `projects.changed` / `sessions.changed` events fire alongside, for a page too
/// old to read the push. Changed files are served separately via
/// `GET /api/v1/sessions/:id/changes`.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct SpineView {
    /// Every project in the workspace.
    pub projects: Vec<ProjectView>,
    /// Every agent session in the workspace.
    pub sessions: Vec<SessionView>,
    /// Every companion terminal in manual `sort_order`. Each carries a tagged
    /// [`TerminalOwnerView`] so clients handle owner kinds exhaustively.
    pub terminals: Vec<TerminalView>,
    /// Core-computed sidebar grouping (projects + sessions, with orphaned
    /// sessions surfaced) so both surfaces render an identical tree without
    /// re-deriving grouping at the interface.
    pub sidebar: crate::sidebar::SidebarModel,
}

/// The build-/config-static snapshot a web client fetches ONCE on load via
/// `GET /api/v1/bootstrap`. These fields change only on a config reload, which
/// signals the client to refetch with a `config.changed` event (see
/// [`Engine::bootstrap`]).
#[derive(Debug, Clone, PartialEq, Serialize)]
#[expect(
    clippy::struct_excessive_bools,
    reason = "independent settings and facts sent to the web client as JSON booleans"
)]
pub struct BootstrapView {
    /// Configured provider command names, sorted. Surfaced so a client can
    /// populate a per-project default-provider picker.
    pub available_providers: Vec<String>,
    /// What config currently says a dropped file's path should look like for each
    /// configured provider, keyed by the `[providers.<name>]` block name.
    ///
    /// The fallback the browser uses for a pane with no live process to read
    /// from: a dormant tab, a tab whose launch has not reached the client yet, or
    /// an older server. It rides the bootstrap document, so a config reload
    /// refreshes it through the same `config.changed` refetch.
    ///
    /// Purely a projection of config: a live process never writes into it, and
    /// what one launched with is published per tab on the spine in
    /// [`AgentTabView::drop_paste`]. A provider name absent from this map
    /// resolves to the default form (`bare`) and no length limit.
    pub provider_drop_paste: BTreeMap<String, DropPasteView>,
    /// Text macros from `[macros]` in `config.toml`, in config (`IndexMap`) order.
    /// The web surfaces these two ways: the terminal-pane quick-picker filters
    /// by the focused target's surface and types one into that pane, and the
    /// macro-editor dialog lists/edits them (which is why `text` is exposed: the
    /// web session is authenticated). A config reload that changes `[macros]`
    /// rebuilds this, delivered by a `config.changed` refetch.
    pub macros: Vec<MacroView>,
    /// The version of `macros` ([`crate::wire::macros_version`]), sent back on a
    /// whole-list save so a list changed since is refused, not overwritten.
    pub macros_version: String,
    /// Web-surface welcome-screen tips, from the shared `dux_core::welcome` list.
    pub welcome_tips: Vec<String>,
    /// Mirrors the binary's display version ('vX.Y.Z' or 'development'); the web shows it in the sidebar brand block.
    pub dux_version: String,
    /// Mirrors `defaults.enable_randomized_pet_name_by_default`. When true, the
    /// web new-agent dialog pre-checks its "Use randomized pet name" box (and
    /// requests a generated name on open), matching the TUI's prompt default.
    pub randomize_agent_names_by_default: bool,
    /// Mirrors `defaults.copy_uncommitted_changes_by_default`. Seeds the web
    /// create dialog's "Copy uncommitted changes" checkbox; the per-agent
    /// choice rides the create request, so this stays read-only exposure.
    pub copy_uncommitted_changes_by_default: bool,
    /// Whether the new-agent-from-PR flow is available (GitHub integration on +
    /// `gh` installed and authenticated; see `Engine::pr_agent_command_available`).
    /// The web dialog hides/disables its "From PR" mode with a quiet explanation
    /// when false, matching the TUI's gating of the `new-agent-from-pr` command.
    pub gh_available: bool,
    /// Mirrors the raw `config.ui.github_integration` flag, distinct from
    /// `gh_available`, which is the composite (integration on AND `gh`
    /// installed/authed). Distinct from `gh_available` so the web can reason
    /// about the user's raw preference independently of whether `gh` is
    /// currently reachable (a banner the user can't currently see is still a
    /// real preference once `gh` comes back).
    pub github_integration: bool,
    /// The hosts an address typed into the clone dialog is read as GitHub's
    /// on ([`Engine::clone_github_hosts`]), so the browser suggests the same
    /// destination folder the clone will use. It moves when the GitHub
    /// integration is switched, from a browser or from the terminal UI, and
    /// when a `gh` probe moves the host policy; each of those has browsers
    /// refetch this document.
    pub github_hosts: crate::gh::GithubHosts,
    /// Mirrors `config.ui.copy_on_select`: whether selecting text in the web
    /// terminal auto-copies it (default true). Read by the terminal pane and by
    /// the web's Preferences dialog.
    pub copy_on_select: bool,
    /// Mirrors `config.ui.terminal_font_family`: a font name installed on the
    /// viewing device, placed ahead of dux's bundled terminal font stack.
    /// Empty means "use the bundled stack only." Web UI only.
    pub terminal_font_family: String,
    /// Mirrors `config.ui.terminal_font_size`, already normalized through
    /// [`crate::config::normalized_terminal_font_size`] so the browser never
    /// receives an out-of-range value. Web UI only.
    pub terminal_font_size: u16,
    /// Mirrors `config.ui.compose_bar`: WHEN the web's touch terminal shows the
    /// compose bar (the buffered phone typing surface with native autocorrect)
    /// and redirects a terminal tap into it. One of `"auto"` (the default,
    /// decided in the browser from `pointer: coarse`), `"always"` or `"never"`.
    ///
    /// Normalized through [`crate::config::ComposeBarMode`] on the way out, so
    /// the browser never receives a value it has no case for. Read by the
    /// terminal pane and by the web's Preferences dialog. Web-only.
    pub compose_bar: String,
    /// Mirrors `config.ui.mobile_accessory_bar`: whether the web's mobile
    /// terminal screens show the accessory key bar (Esc/Tab/Ctrl/Alt/arrows),
    /// default true. A pure render gate read by the terminal pane and by the
    /// web's Preferences dialog. Web-only.
    pub mobile_accessory_bar: bool,
    /// Mirrors `config.ui.upload_write_gitignore`: whether the agent upload
    /// directory keeps a `.gitignore` holding a single `*`, so a file dropped
    /// or pasted onto an agent stays invisible to git. Published so the web's
    /// Preferences dialog shows the row's real current value. Its companion
    /// `ui.upload_directory` is deliberately not a preference row: editing a path
    /// in a text field needs a directory picker to be worth offering. Web-only
    /// behavior, as the setting itself is.
    pub upload_write_gitignore: bool,
    /// Mirrors `config.ui.upload_pasted_text_chars`, already normalized: how many
    /// characters a text paste onto an agent pane may run to before the web saves
    /// it as a `.txt` file and pastes that file's path instead of typing the
    /// text. `0` switches the behaviour off.
    ///
    /// Normalized here as well as at load, like `terminal_font_size`, because
    /// `set_settings` and the raw config editor both put a fresh value in memory
    /// without going through `load_config`, and an out-of-range number reaching
    /// the browser would turn every prompt into a file.
    ///
    /// A terminal has no use for it: a long paste into a shell is a command or a
    /// heredoc, and dux never files one away.
    pub upload_pasted_text_chars: usize,
    /// Mirrors `config.ui.auto_reopen_agents`: the GLOBAL startup auto-reopen
    /// switch (default false). When on, agents that were running when dux last
    /// exited (and have their per-agent opt-in) are relaunched at startup, by
    /// the TUI and by `dux serve` alike. Read by the web's Preferences dialog.
    pub auto_reopen_agents: bool,
    /// Mirrors `config.ui.attention_grace_seconds`: seconds the attention
    /// indicators stay visible in the web UI after the browser tab returns to
    /// the foreground, before the focused agent's needs-attention flag
    /// clears (default 3; 0 clears immediately). Web-only; read by the
    /// terminal pane's viewed-ping scheduling.
    pub attention_grace_seconds: u64,
    /// Mirrors `config.capabilities.web_notifications`: whether the web UI bridges
    /// an agent's notification sequences to a browser desktop Notification (default
    /// true). The browser still only fires after the visitor grants permission and
    /// only while the tab is backgrounded. Older servers omit it (treated as true).
    pub web_notifications: bool,
    /// Mirrors `config.capabilities.hyperlinks`: whether the web terminal renders
    /// OSC 8 hyperlinks as clickable (http/https only). Older servers omit it
    /// (treated as true).
    pub hyperlinks: bool,
    /// The normalized `config.capabilities.clipboard_passthrough` mode ("focused",
    /// "always", or "off"), governing whether an agent's OSC 52 clipboard SET
    /// reaches the visitor's browser clipboard. Serialized as its canonical string
    /// (an unrecognized config value normalizes to "focused").
    ///
    /// `config.capabilities.passthrough` is resolved into this value rather than
    /// published beside it, so the browser reads one answer: `passthrough =
    /// false` publishes "off" here. It deliberately does not touch
    /// `web_notifications`, the only switch over browser desktop notifications.
    /// Older servers omit this field, so the web falls back to "focused".
    pub clipboard_passthrough: String,
    /// Mirrors `config.ui.pr_banner_position` ("top" | "bottom"). Desktop web
    /// places the PR banner lane above the terminal when "top" and below it when
    /// "bottom", matching the TUI's `pr_banner_at_bottom` semantics. Mobile
    /// ignores this and always renders the banner on top.
    pub pr_banner_position: String,
    /// Mirrors `config.ui.hide_finished_pull_requests`, which the pull request
    /// bar's menu and the Preferences dialog show and flip.
    pub hide_finished_pull_requests: bool,
    /// Mirrors `config.ui.agent_sort`. The web flat agent list initializes its
    /// sort control from this so a chosen order (including the manual drag order)
    /// survives restarts and is shared across clients. Older servers omit it, so
    /// the web treats a missing value as "active".
    pub agent_sort: String,
    /// Mirrors `config.ui.agent_scrollback_lines`. The web sizes each xterm.js
    /// instance's scrollback to this so it can retain the full history the
    /// reconnect repaint replays. Without it, xterm.js silently caps at its
    /// 1000-line default and trims the replayed history.
    pub agent_scrollback_lines: usize,
    /// Mirrors `config.ui.show_changes_pane`. The desktop web hides the
    /// right-hand Changes pane when false. The runtime hide/show controls (the
    /// Changes actions menu's hide item, the header's show button) persist this
    /// same preference on every flip; the browser's client-side override is
    /// only an optimistic echo, dropped once the refreshed bootstrap confirms
    /// the value. Older servers omit it, so the web treats a missing value as
    /// `true`.
    pub show_changes_pane: bool,
    /// Global environment variables from `[env]` in `config.toml`, applied to
    /// every spawned provider/terminal. Surfaced so a client can pre-fill an
    /// edit dialog.
    pub global_env: std::collections::BTreeMap<String, String>,
    /// The version of `global_env` ([`crate::wire::global_env_version`]), sent
    /// back on the global environment dialog's save for the same reason.
    pub global_env_version: String,
    /// Mirrors `config.ui.status_clear_seconds`. The web honors it for toast
    /// auto-dismiss, and every tone dismisses: an info/success toast clears
    /// this many seconds after it arrives, a warning at
    /// [`WARNING_CLEAR_FACTOR`](crate::statusline::WARNING_CLEAR_FACTOR) times
    /// that and an error at four times, so this one value grades them all. 0 disables auto-clear
    /// for those final states. (A busy toast is not a final state: the web
    /// retires it on its own fixed leak guard, comfortably longer than
    /// `statusline::BUSY_TIMEOUT`.)
    pub status_clear_seconds: u16,
    /// Mirrors the top-level `shutdown_timeout_seconds`, already clamped to
    /// [`MAX_SHUTDOWN_TIMEOUT_SECONDS`](crate::config::MAX_SHUTDOWN_TIMEOUT_SECONDS):
    /// how long dux waits for a child it has asked to shut down before forcing
    /// it. Deliberately the top-level value and not `server.shutdown_timeout_seconds`,
    /// because this is the grace a per-agent detach actually gets. The detach
    /// confirmation quotes it, so it is projected rather than hardcoded in the
    /// browser, and clamped so the dialog cannot promise a wait that will not
    /// happen.
    pub shutdown_timeout_seconds: u64,
    /// Mirrors `config.server.title`: the operator-chosen display name for this
    /// dux instance. The web shows it as the browser tab title and the brand
    /// wordmark above the version in the projects pane, and resolves an
    /// empty/whitespace value to "dux". Older servers omit it (the web treats a
    /// missing value as "dux").
    pub title: String,
    /// Mirrors `config.server.favicon`: empty means the original full-color yellow
    /// duck; one of the curated tint colors (violet, blue, sky, cyan, teal, green,
    /// amber, orange, red, pink, rose) recolors a flat duck silhouette. The web
    /// resolves and applies it; an unrecognized value falls back to the default
    /// duck. Older servers omit it (the web treats a missing value as the default).
    pub favicon: String,
    /// The per-agent tab cap (`config.ui.agent_tabs_max`, normalized/clamped),
    /// INCLUDING the session-slot tab. The web disables the "+" add-tab affordance once a
    /// session already has this many tabs; the server re-enforces it on create.
    /// Older servers omit it, so the web falls back to a sane default.
    pub agent_tabs_max: u16,
    /// Mirrors `config.ui.always_show_tab_strip`: when true the web always
    /// renders the agent tab strip and the terminal dock's strip, even when a
    /// session has only one tab. Default false shows them only once the agent
    /// has two or more tabs or two or more terminals.
    /// Changing it from the web's Preferences dialog persists the new value
    /// here.
    /// Older servers omit it, so the web treats a missing value as `false`.
    pub always_show_tab_strip: bool,
    /// Mirrors `config.ui.tab_reaches_agent`: when true the TUI's typeable
    /// center pane sends Tab and Shift-Tab to the agent instead of cycling
    /// panes. Projected only so the web's Preferences dialog can show and
    /// change it; nothing in the web UI reads it for its own behavior. Older
    /// servers omit it, so the web treats a missing value as `false`.
    pub tab_reaches_agent: bool,
    /// Mirrors `config.ui.nerd_font_icons`: whether the TUI draws its icons
    /// from a Nerd Font. Projected only so the web's Preferences dialog can
    /// show and change it; the web draws its own icons. Older servers omit it,
    /// so the web treats a missing value as `false`.
    pub nerd_font_icons: bool,
    /// Mirrors `config.ui.extended_keys`: whether the TUI asks its host
    /// terminal for extended keys (`"auto"`, `"on"` or `"off"`). Normalized
    /// through [`crate::config::ExtendedKeysMode`] on the way out, so the
    /// browser only ever sees a mode it knows. Projected only so the web's
    /// Preferences dialog can show and change it; the web's own keys are
    /// unaffected. Older servers omit it, so the web treats a missing value as
    /// `"auto"`.
    pub extended_keys: String,
    /// Mirrors `config.ui.attention_indicator`: whether an attention
    /// glyph/dot/tab-title/favicon cue is shown at all when an agent asks for
    /// attention (default true). The settings modal's "Both surfaces" group
    /// exposes this alongside `attention_on_bell`. Older servers omit it, so
    /// the web treats a missing value as `true`. Keep this in sync with the web
    /// `settingsDescriptors.ts` (see the cross-reference comment there).
    pub attention_indicator: bool,
    /// Mirrors `config.ui.attention_on_bell`: whether a plain terminal bell is
    /// also treated as an attention request (default true; has no effect when
    /// `attention_indicator` is false). Older servers omit it, so the web
    /// treats a missing value as `true`.
    pub attention_on_bell: bool,
    /// Mirrors `config.defaults.provider`: the GLOBAL default provider for new
    /// agents in projects without a project-specific override, matching the
    /// TUI's `change-default-provider` palette command. Distinct from
    /// `ProjectView::default_provider`, which is the effective PER-PROJECT
    /// value (global default or project override). Named `global_` here so it
    /// cannot be confused with that per-project field when read alongside it.
    /// Older servers omit it, so the web falls back to "claude".
    pub(crate) global_default_provider: String,
    /// Version token for the provider list and default provider ([`crate::wire::providers_version`]).
    pub providers_version: String,
    /// The first-run welcome screen's content, from `dux_core::welcome_screen`.
    /// Projected unconditionally, because the app menu can open the screen on
    /// demand and the content is config-static. Distinct from `welcome_tips`,
    /// the rotating idle-pane tip list.
    pub welcome_screen: WelcomeScreenView,
    /// `dux_core::urls::WEBSITE`: where the welcome screen's secondary button
    /// goes. Projected rather than hardcoded client-side so the surfaces cannot
    /// disagree about a dux URL (see the `urls` module docs).
    pub website_url: String,
    /// The first-load screen this launch should show, or `None` for neither.
    ///
    /// Not engine state, and [`Engine::bootstrap`] always leaves it `None`: the
    /// web server computes the plan once at startup, holds it in memory and
    /// injects it on every request, so a browser connecting a minute later still
    /// receives the screen. The version is stamped as seen when the user
    /// dismisses it, never when the plan is computed.
    pub pending_first_load: Option<PendingFirstLoadView>,
    /// Mirrors `config.ui.disable_automated_welcome_screen`: suppresses the
    /// AUTOMATIC first-run welcome only. The app menu's "Welcome screen…" still
    /// opens it. Read by the web's Preferences dialog.
    pub disable_automated_welcome_screen: bool,
    /// Mirrors `config.ui.disable_release_notes`: suppresses the AUTOMATIC
    /// what's-new screen after a version change only. The app menu's "What's
    /// new…" still opens it. Read by the web's Preferences dialog.
    pub disable_release_notes: bool,
    /// Mirrors `config.server.file_drop_max_bytes`: the per-file size cap for a
    /// file dropped onto a pane, where `0` switches the feature OFF.
    ///
    /// Projected so a browser can tell whether the feature exists at all; the
    /// server stays the enforcement and refuses the upload either way.
    ///
    /// Not yet known is not enabled: an older server omits the field, and the
    /// browser renders before the bootstrap document arrives, so an absent value
    /// is treated as off rather than advertising a drop target for a feature that
    /// may be switched off.
    pub file_drop_max_bytes: usize,
    /// Mirrors `config.server.replay_wait_seconds`: how long, in seconds of
    /// VISIBLE time, a terminal pane waits for its screen to arrive after its
    /// connection opens before it offers Reconnect.
    ///
    /// One of the timings the browser's attach state machine needs and the server
    /// never reads. They ride this document like every other config-derived
    /// value, so a config reload retimes every open tab with no restart.
    pub replay_wait_seconds: u32,
    /// Mirrors `config.server.reconnect_backoff_cap_seconds`: the longest gap
    /// the browser leaves between two automatic reconnect attempts.
    pub reconnect_backoff_cap_seconds: u32,
    /// Mirrors `config.server.reconnect_attempts`: how many consecutive
    /// reconnect attempts the browser makes before it stops trying, where `0`
    /// means never give up.
    pub reconnect_attempts: u32,
    /// Mirrors `config.server.reconnect_attempt_timeout_seconds`: how long one
    /// attempt may sit unopened before it is abandoned and counted as failed.
    pub reconnect_attempt_timeout_seconds: u32,
    /// Mirrors `config.server.changes_request_timeout_seconds`: how long the
    /// Changes pane waits for one changed-files request before giving it up.
    pub changes_request_timeout_seconds: u32,
    /// Mirrors `config.server.new_agent_request_timeout_seconds`: how long the
    /// New agent form waits for the server's first answer to its create.
    pub new_agent_request_timeout_seconds: u32,
    /// Mirrors `config.server.heartbeat_seconds`: how often a visible page
    /// checks that its terminal connection is really alive.
    pub heartbeat_seconds: u32,
    /// Mirrors `config.server.heartbeat_deadline_seconds`: how long, in seconds
    /// of VISIBLE time, the page waits for that answer before forcing a plain
    /// reconnect.
    pub heartbeat_deadline_seconds: u32,
    /// Mirrors `config.server.tailscale` as its canonical tri-state name
    /// ("auto" | "yes" | "no"), so the Preferences row shows the saved mode. An
    /// unrecognized config value projects as "auto", which is what the serve
    /// path degrades it to.
    pub tailscale_mode: String,
    /// Whether the RUN was started with `--no-tailscale`, which outranks the
    /// saved mode for as long as it lasts.
    ///
    /// Not engine state, and [`Engine::bootstrap`] always leaves it `false`: the
    /// flag belongs to the process that parsed the command line, so the web
    /// server injects it per request, as it does `pending_first_load`. Without it
    /// the Preferences row offers a mode the run will refuse.
    pub tailscale_forced_no: bool,
}

/// Normalized settings of one configured provider for `GET /api/v1/providers`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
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
    /// Scroll-forwarding override: `None` auto, `Some(true)` always, `Some(false)` never.
    pub forward_scroll: Option<bool>,
    /// Web file-drop path format: `bare`, `single_quoted`, `double_quoted`, or `backslash_escaped`.
    pub web_dragdrop_paste: String,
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
        }
    }
}

/// One project whose explicit default provider names a provider.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct ProviderProjectUseView {
    /// Project id.
    pub id: String,
    /// Project display name.
    pub name: String,
}

/// One agent whose configured provider (its first tab) names a provider.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct ProviderAgentUseView {
    /// Session id.
    pub id: String,
    /// Agent display name.
    pub name: String,
    /// Whether the agent's first tab currently has a live or launching process.
    pub running: bool,
}

/// One extra tab whose configured provider names a provider.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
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
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize)]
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
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct ProviderEntryView {
    /// Provider name (the `<name>` in `[providers.<name>]`).
    pub name: String,
    /// True for dux's five built-in providers; false for user-added providers.
    pub built_in: bool,
    /// Active normalized settings in the running dux.
    pub settings: ProviderSettingsView,
    /// Shipped defaults for a built-in provider; `None` for user-added providers.
    pub shipped: Option<ProviderSettingsView>,
    /// Current references to this provider across the running engine.
    pub usage: ProviderUsageView,
}

/// Complete providers snapshot returned by `GET /api/v1/providers`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct ProvidersView {
    /// Effective global default provider for new agents.
    pub default_provider: String,
    /// Version token to echo back on `PUT /api/v1/providers`.
    pub version: String,
    /// Configured providers in config order.
    pub providers: Vec<ProviderEntryView>,
}

/// One numbered getting-started step, projected from
/// `dux_core::welcome_screen::WelcomeStep`. The number is carried, not derived
/// from an array index, so the client never has to re-derive the sequence.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct WelcomeStepView {
    /// The step's position in the sequence, from 1.
    pub number: u8,
    /// The step's title.
    pub title: String,
    /// What the step asks the user to do.
    pub detail: String,
}

/// The first-run welcome screen's content, projected from
/// `dux_core::welcome_screen::WelcomeScreen`.
///
/// Plain prose and titles: the client renders text, never Markdown. Core does
/// the trimming so neither surface needs a Markdown renderer.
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
    /// Project the welcome content for the machine whose config lives at
    /// `config_path`.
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

/// The pending first-load screen: which one, plus the release notes when the
/// screen is the what's-new one.
///
/// Deliberately minimal. The welcome screen needs no payload here because its
/// content rides [`BootstrapView::welcome_screen`] unconditionally, so this
/// carries only what is specific to THIS launch.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct PendingFirstLoadView {
    /// `"welcome"` | `"whats_new"`. A string, not a bool, so a third screen can
    /// be added without reshaping the wire.
    pub screen: String,
    /// The release notes for the running version. `Some` exactly when `screen`
    /// is `"whats_new"`: the gate never shows that screen without notes in hand
    /// (a failed fetch downgrades the plan to "show nothing").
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

/// A single text macro projected for web clients, from
/// `dux_core::config::MacroEntry`. Order in [`BootstrapView::macros`] matches the
/// config `IndexMap`.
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
    /// The project's configured leading/default branch, if known. Surfaced so a
    /// client can show the default branch in a project-info view. `None` when it
    /// has not been detected yet (e.g. a missing checkout).
    pub leading_branch: Option<String>,
    /// When this project was first added, as an RFC 3339 / ISO 8601 string.
    /// Empty when no store row exists yet (a freshly constructed project that
    /// has not been persisted). Surfaced so a client can show an "added" date.
    pub created_at: String,
}

/// The serialized workspace of an agent: a tagged union, one variant per
/// [`crate::model::AgentWorkspace`] variant, mirroring [`TerminalOwnerView`]'s
/// shape. Because the client receives the tag it can switch on it exhaustively
/// (see `crates/dux-web/web/src/lib/agentWorkspace.ts`, whose switches end in
/// `assertNever`) instead of inferring an agent's kind from whether some string
/// happened to be empty.
///
/// The git fields live inside the managed variant, so there is no shape in which
/// a standalone agent carries a branch name at all.
#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum AgentWorkspaceView {
    /// A working copy dux created and owns, inside a project.
    Managed {
        /// The project the working copy belongs to.
        project_id: String,
        /// The branch the working copy is on now.
        branch_name: String,
        /// The branch this agent was created on, immutable. Distinct from
        /// `branch_name` (the current branch, which tracks the worktree). When
        /// they differ the current branch has drifted since creation.
        initial_branch: String,
        /// Where the agent's branch came from ("created" | "attached" |
        /// "adopted" | "unknown"), which decides whether deleting the agent may
        /// delete the branch. The delete dialog's copy turns on it.
        branch_provenance: String,
        /// The branch this agent was forked from (its fork point / leading
        /// branch).
        source_branch: String,
        /// The working copy's path on the server.
        worktree_path: String,
        /// The same path shortened against the server's home directory, for
        /// display. Computed here for the same reason the folder's label is:
        /// the browser may not be on the server's machine.
        worktree_label: String,
        /// Whether that directory is gone from disk. An agent can delete its own
        /// working copy from inside it, and everything downstream (the changes
        /// panel, the row, the recreate action) turns on this one fact.
        worktree_missing: bool,
        /// The sentence explaining why the changes region is quiet, when it is.
        /// Empty while the working copy is there.
        quiet_reason: String,
        /// Whether the working copy has no branch checked out right now (a
        /// detached checkout, a rebase or a bisect in progress). `branch_name`
        /// then still names the branch it was last on, and the changes panel
        /// says so until a branch is checked out again.
        no_branch_checked_out: bool,
        /// Whether this agent's provider resumes its prior conversation when it
        /// comes up in the same directory. Carried because the recreate
        /// confirmation promises exactly that, and a provider with no
        /// directory-scoped resume (copilot ships with none) would have it
        /// promising something that cannot happen.
        conversation_resumes: bool,
        /// What the recreate confirmation says about the running tabs and
        /// offers to restart, decided here so the browser asks no CLI question
        /// of its own. `None` while the working copy is there.
        recreate: Option<RecreateView>,
    },
    /// A standalone agent's folder: one the user chose, or one dux created.
    Folder {
        /// The folder as it exists on the SERVER's filesystem.
        folder_path: String,
        /// Whether dux created the folder, which is what lets the delete
        /// dialog offer to delete it with the agent.
        created_by_dux: bool,
        /// The same folder shortened against the server's home directory, for
        /// display. Computed here because the browser may not be on the
        /// server's machine and so cannot shorten it correctly itself.
        folder_label: String,
        /// The live repository verdict for the folder: "`working_repo`" |
        /// "`inside_repo_rooted_elsewhere`" | "`no_repo`" | "indeterminate" |
        /// "unprobed" (nobody has looked yet; it gates as "indeterminate" does,
        /// but its quiet reason reads as a wait rather than a fault). The changes
        /// region renders a real repository view for the first and its quiet copy
        /// otherwise. Decided on the server so both surfaces show the same answer
        /// the server acted on.
        repo_status: String,
        /// The sentence explaining why the changes region is quiet, when it is.
        /// Carried rather than re-authored client-side so the TUI and the web
        /// say the same thing.
        quiet_reason: String,
    },
}

/// The recreate confirmation's view of an agent whose working copy is gone.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct RecreateView {
    /// The running tabs sorted by what each does once the copy is back, or the
    /// slot tab alone when none is running: what the running-tab paragraph is
    /// written from.
    pub running: crate::working_copy::RunningTabs,
    /// The providers of the running tabs the confirmation offers to restart,
    /// one per tab in strip order. Empty means the dialog has no checkbox.
    pub restart_offer: Vec<String>,
}

use crate::working_copy::ConversationResume;

impl AgentWorkspaceView {
    /// Project the model workspace, folding in the live repository verdict a
    /// folder needs (the model does not carry it: it is engine state, refreshed
    /// by a probe).
    pub(crate) fn from_workspace(
        workspace: &crate::model::AgentWorkspace,
        repo_status: crate::git::FolderRepoStatus,
        conversation: ConversationResume,
        recreate: Option<RecreateView>,
        checkout: crate::worker::BranchCheckout,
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
                    quiet_reason: crate::working_copy::quiet_reason(
                        repo_status,
                        worktree,
                        crate::model::AgentWorkspaceKind::Managed,
                    )
                    .unwrap_or_default(),
                    no_branch_checked_out: checkout == crate::worker::BranchCheckout::NoBranch,
                    conversation_resumes: conversation == ConversationResume::Resumes,
                    recreate,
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
        }
    }
}

/// The wire spelling of a [`crate::git::FolderRepoStatus`]. Its own function
/// rather than a method on the enum, because the enum lives in `git` and the
/// wire vocabulary belongs here with the rest of the projections.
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
    /// The id of this agent's **session-slot tab**: its first tab. Closing that
    /// tab hands the slot on, so the pointer moves; what cannot be closed is an
    /// agent's only tab. Published so the browser never has to infer slot-ness
    /// from the session id (see `AgentSession::slot_tab_id`); every slot-ness
    /// decision in the web client reads this field.
    pub slot_tab_id: String,
    /// Whether this agent has a live provider process to ask to shut down, which
    /// is what the browser's "Detach agent…" entry is gated on.
    ///
    /// Projected rather than derived in the browser from the tab rows: the
    /// engine's own [`Engine::live_tab_ids`] is the one oracle the teardown and
    /// the terminal UI's palette gate also ask, and three surfaces re-deriving
    /// it is three chances to answer differently for the same agent. In
    /// particular it is NOT `status == "active"` and not in-flight aware: a tab
    /// whose launch has not produced a PTY yet has no process to ask anything
    /// of.
    pub detachable: bool,
    /// Provider tabs for this session in strip order, the session-slot tab (the
    /// one named by `slot_tab_id`) wherever the user left it. Always non-empty.
    /// The client shows the tab strip only when `tabs.len() >= 2`.
    pub tabs: Vec<AgentTabView>,
    /// Whether the session's PTY has emitted any output yet. The web UI shows a
    /// readiness spinner until this is true.
    pub has_output: bool,
    /// Whether the agent is actively streaming output right now (PTY data within
    /// [`crate::engine::AGENT_STREAMING_WINDOW`]). A hysteresis boolean, not a
    /// timestamp: it stays `true` for the whole window after the latest byte, so
    /// a steadily streaming agent produces a stable `working: true` until a
    /// transition.
    pub working: bool,
    /// Whether the user is currently typing into any of this agent's tabs (a
    /// keystroke landed within [`crate::engine::AGENT_INPUT_SUPPRESSION_WINDOW`]).
    /// Rolled up any-tab like `working`, and deliberately disjoint from it:
    /// `working` already excludes typing (via [`crate::engine::Engine::is_agent_streaming`]),
    /// so a tab is at most one of typing/working at a time.
    pub typing: bool,
    /// Whether any of this agent's tabs currently needs attention (a permission
    /// prompt, a finished turn) that the user has not yet looked at. Rolled up
    /// any-tab, mirroring `working`. Memory-only runtime state; the web surfaces
    /// this as a sidebar dot, a browser-tab count, and a favicon dot.
    pub needs_attention: bool,
    /// Session creation time as an RFC 3339 / ISO 8601 string. Exposed so both
    /// surfaces can compute the same "recently created" display order over the
    /// shared `config.ui.agent_sort` mode, so a sort set on either stays in sync
    /// by construction.
    pub created_at: String,
    /// Session last-update time as an RFC 3339 / ISO 8601 string. Mirror of
    /// `created_at`; backs the shared "recently updated" display sort.
    pub updated_at: String,
    /// The tab id the user last focused on this agent, verbatim from
    /// [`crate::model::AgentSession::last_focused_tab`]. `None` (or a value
    /// naming a tab no longer in `tabs`) means "no memory" and callers should
    /// resolve to the session-slot tab (`id`). See
    /// `crates/dux-web/web/src/lib/agentTabs.ts`'s `resolveFocusedTab` for the
    /// web-side resolver and [`crate::model::AgentSession::resolved_focused_tab`]
    /// for the shared rule.
    pub last_focused_tab: Option<String>,
}

/// The serialized owner of a terminal: a TAGGED union, one variant per
/// [`crate::model::TerminalOwner`] variant, carrying the owner's id. This is the
/// wire counterpart of the owner methods on `TerminalOwner`: because the client
/// receives the tag, it can switch on it exhaustively (see
/// `crates/dux-web/web/src/lib/terminalOwner.ts`, whose switches end in
/// `assertNever`) instead of inferring ownership from which collection a
/// terminal happened to be nested in.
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
    /// A standalone terminal, belonging to no agent and no project. There is no
    /// owner id to send, so it carries what its row names it by: the directory it
    /// opened in, home collapsed to `~` ([`crate::home_path::shorten_home`]),
    /// which is the row's second line and the sidebar search key. Collapsed
    /// server-side because the browser may be on another machine.
    Standalone {
        /// The directory the terminal opened in, home collapsed to `~`.
        cwd_label: String,
    },
}

impl crate::model::TerminalOwner {
    /// Presentation: project the owner onto the wire. Exhaustive, so a new owner
    /// kind cannot reach the browser as an untagged or missing owner.
    ///
    /// `cwd` is the directory the terminal was spawned in
    /// ([`crate::pty::PtyClient::spawn_dir`]); only the standalone kind uses it,
    /// because only it names itself by where it is. Deliberately the spawn
    /// directory rather than a live probe: this string feeds the spine's change
    /// fingerprint, so a value that moved on every `cd` would churn the sidebar
    /// and make the row's search key unstable.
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
    /// Who this terminal belongs to, tagged. Every terminal carries its own
    /// owner now that they arrive as one flat collection rather than nested
    /// under the session or project that owns them.
    pub owner: TerminalOwnerView,
    /// The terminal's display label.
    pub label: String,
    /// Whether the terminal's PTY has emitted any output yet.
    pub has_output: bool,
    /// Whether this terminal is busy ([`crate::engine::Engine::terminal_is_working`]):
    /// it is streaming output right now, OR a foreground app is running in it even
    /// while quiet (a set `foreground_cmd`, i.e. the shell no longer owns the
    /// terminal foreground). Typing takes precedence, so this excludes the echo of
    /// the user's own typing. Terminals have no detached or needs-attention notion,
    /// so those fields are deliberately absent here.
    pub working: bool,
    /// Whether the user is currently typing into this terminal (a keystroke
    /// landed within [`crate::engine::AGENT_INPUT_SUPPRESSION_WINDOW`]). Disjoint
    /// from `working`, which excludes typing.
    pub typing: bool,
    /// The command currently running in the foreground of this terminal, or
    /// `None` when the shell itself is idle in the foreground. Projected verbatim
    /// from [`crate::model::CompanionTerminal::foreground_cmd`], which the engine
    /// refreshes at most every ~2s
    /// ([`crate::engine::FOREGROUND_REFRESH_INTERVAL`]), so this field changes
    /// slowly and the coarse `sessions.changed` signal stays calm. The web UI
    /// shows this as the terminal's title when present, falling back to `label`.
    pub foreground_cmd: Option<String>,
    /// The manual (drag) position, ascending: an agent's terminal's own
    /// [`crate::model::CompanionTerminal::sort_order`], or for a tab of a
    /// terminal row its row's [`crate::model::TerminalRow::sort_order`], the
    /// same for every tab. The base order both surfaces render before applying
    /// the active sort mode. Runtime-only, like the terminal itself.
    pub sort_order: u64,
    /// Terminal spawn time as an RFC 3339 / ISO 8601 string. Same representation
    /// as [`SessionView::created_at`], so both surfaces can compute the same
    /// "recently created" order across terminals and agents. Immutable.
    pub created_at: String,
    /// Terminal last-activity time as an RFC 3339 / ISO 8601 string: the wall
    /// clock of the terminal's most recent PTY activity
    /// ([`crate::engine::Engine::terminal_activity_at`]), falling back to `created_at`
    /// when the terminal has not emitted or received anything yet. Backs the
    /// shared "recently updated" display sort; mirror of [`SessionView::updated_at`].
    pub updated_at: String,
    /// The connection id currently holding input+sizing ownership of this
    /// terminal's PTY, or `None` when nobody drives it.
    ///
    /// The exact mirror of [`AgentTabView::input_owner`], for the same reason and
    /// with the same wire shape: ownership lives in the web layer's registry, not
    /// in the engine, so the engine projects `None` here and the spine overlay
    /// stamps the real value. A string, so it compares directly against the
    /// `owner` field of the `pty.owner` handover frames and the PTY handshake,
    /// which is what a client matches against its own PTY-socket ids.
    ///
    /// A terminal pane's take-over card reads it to tell a stale driver name from
    /// a fresh one.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub input_owner: Option<String>,
    /// The raw `User-Agent` of the device behind [`Self::input_owner`], when it
    /// sent one. Stamped by the same overlay, so a page with no socket of the
    /// row can still name who drives it.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub input_owner_device: Option<String>,
    /// A project or standalone terminal's manual place in the agents list: the
    /// agent its row sits right after in the stored agent order, absent for the
    /// top. Projected from [`crate::model::TerminalRow::list_after`], the same
    /// for every tab of the row; an agent's own terminals are not list rows and
    /// never carry it.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub list_after: Option<String>,
    /// The row of the agents list a project or standalone terminal is a tab
    /// of, and its place among the row's tabs. Absent for an agent's own
    /// terminal, which sits with its agent.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub row: Option<TerminalRowPlaceView>,
}

/// Where a project or standalone terminal sits in its row: one list row per
/// row id, its tabs in `tab_index` order.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct TerminalRowPlaceView {
    /// The row's id (`trow-N`). It stays the same for the row's whole life,
    /// whichever of its tabs close, and is what a whole-row request names.
    pub id: String,
    /// This terminal's place among the row's tabs, from 0. The tab at 0 is
    /// the one the row is named after.
    pub tab_index: usize,
    /// How many tabs the row has.
    pub tab_count: usize,
}

/// The base order of the flat terminal collection: `sort_order` ascending, the
/// tabs of one row together in tab order, and the id breaking any other tie so
/// the order never depends on the map it was read from.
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
/// into a stable kind plus the payload that kind carries, so a browser can word
/// the sentence without knowing Rust's variants.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub(crate) struct TabRunVerdictView {
    /// One of `launch_failed`, `exited`, `exited_unknown`, `rapid_clean_exit`
    /// (see [`crate::tab_verdict::TabRunEnding::wire_kind`]). A client that does
    /// not recognise a kind must fall back to its generic sentence rather than
    /// printing the kind.
    pub ending: String,
    /// The exit status, for `exited` only.
    pub status: Option<u32>,
    /// The spawn error, for `launch_failed` only.
    pub error: Option<String>,
    /// When the run ended, on the server's run clock
    /// ([`crate::tab_verdict::run_clock_seconds`]). Fixed for the life of the
    /// verdict, so an aging verdict never changes the published document.
    pub ended_at: u64,
    /// The last visible non-blank lines of the run, already capped and
    /// character-truncated by the engine.
    pub excerpt: Vec<String>,
}

impl TabRunVerdictView {
    fn of(verdict: &crate::tab_verdict::TabRunVerdict) -> Self {
        Self {
            ending: verdict.ending.wire_kind().to_string(),
            status: verdict.ending.status(),
            error: verdict.ending.error().map(str::to_string),
            ended_at: verdict.ended_at_run_clock(),
            excerpt: verdict.excerpt.clone(),
        }
    }
}

/// One provider tab of an agent, projected for the tab strip. The session-slot
/// tab is the one named by `SessionView::slot_tab_id`, wherever it sits. Closing
/// it hands the slot to the leftmost other tab, and no tab is privileged for
/// resume, which is decided per provider by liveness at launch (see
/// `Engine::tab_resume_decision`) rather than by position.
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
    /// Position in the strip, counting from 0 on the left. The session-slot tab
    /// can be anywhere, named by `SessionView::slot_tab_id`. Display ordering
    /// only: no tab is privileged (resume is decided dynamically at launch by
    /// liveness, not by position).
    pub order: u32,
    /// When the tab was created, in milliseconds since the epoch. Duplicate
    /// provider labels are numbered by it, so a tab keeps its name when it is
    /// dragged to another place.
    pub created_at_ms: i64,
    /// Whether this tab's PTY is actively streaming (per-tab hysteresis boolean).
    pub working: bool,
    /// Whether the user is currently typing into this tab (a keystroke landed
    /// within [`crate::engine::AGENT_INPUT_SUPPRESSION_WINDOW`]). Disjoint from
    /// `working`, which excludes typing.
    pub typing: bool,
    /// Whether this specific tab needs attention (unacknowledged). The tab strip
    /// marks the flagged tab's pill; the sidebar rolls this up across tabs.
    pub needs_attention: bool,
    /// Whether this tab's PTY has emitted any output yet.
    pub has_output: bool,
    /// Whether a live PTY exists for this tab right now. `false` for a dormant
    /// extra tab (e.g. reopened after a restart). The web client renders the
    /// dormant card from this flag *without* subscribing, because subscribing
    /// would force-launch the provider.
    pub has_live_process: bool,
    /// Whether this tab's last run ended badly: a launch that failed, or a
    /// process that exited non-zero. Only meaningful while `has_live_process` is
    /// `false`, and it separates a tab that is simply not running yet from one
    /// that tried and failed: the web starts the first on selection and shows the
    /// second its diagnosis card, so a failing tab cannot relaunch itself every
    /// time the user looks at it.
    ///
    /// Uniform across every tab, and memory-only, so a restart clears it (see
    /// [`crate::engine::Engine::failed_tab_runs`]).
    ///
    /// Derived from `last_run_verdict`: true exactly when a verdict exists. Kept
    /// as its own field because every gate that reads it asks only the yes/no
    /// question.
    pub last_run_failed: bool,
    /// Why the last run ended badly, when it ended, and the last lines it had on
    /// screen: what the dormant card prints instead of "something went wrong".
    /// `None` exactly when `last_run_failed` is false.
    ///
    /// When the run ended on the server's run clock rather than an age or a
    /// wall-clock timestamp: an age would change the document every second, and
    /// the engine's clock is a monotonic `Instant` with no wall-clock spelling.
    /// The browser ages it against the run clock reading each delivery carries.
    pub(crate) last_run_verdict: Option<TabRunVerdictView>,
    /// What this tab's live process launched with, for a file dropped onto its
    /// pane; `None` when no process is live.
    ///
    /// It rides the spine rather than the bootstrap document because it changes
    /// when a process launches or terminates, which is what refreshes the spine
    /// (`sessions.changed`); the bootstrap document is refreshed by
    /// `config.changed` instead, so a tab relaunched under a different provider
    /// stayed quoted for the previous one until a reconnect.
    ///
    /// Per tab rather than per provider name: two tabs of one provider can have
    /// launched either side of an edit to `[providers.<name>] web_dragdrop_paste`
    /// and each needs the form it started with, and this still answers after the
    /// user renames or removes that block while the tab runs.
    ///
    /// The browser resolves a pane as this, then
    /// [`BootstrapView::provider_drop_paste`] by provider name, then the
    /// defaults, so a live tab keeps what it launched with and a config edit
    /// takes effect on its next launch. Retired with the process by
    /// [`crate::engine::Engine::clear_tab_runtime`].
    pub drop_paste: Option<DropPasteView>,
    /// The ownership-registry participant id that currently owns input for this
    /// tab's PTY, or `None` when nobody does.
    ///
    /// The engine never fills this field. The shared registry lives in
    /// [`crate::pty_owners`], and the serving layer overlays its live snapshot
    /// onto the `/spine` document (before fingerprinting, so an ownership flip
    /// fires `sessions.changed` like any other spine change) and onto the REST
    /// reads. A `SessionView` obtained from the engine directly always has `None`
    /// here.
    ///
    /// The value is the owning registry connection id, stringified: a PTY
    /// socket's id or the background-serving TUI's seat, never the events-socket
    /// `X-Connection-Id`. Publishing the identity rather than a per-client
    /// "elsewhere" boolean keeps the spine one shared document: each client
    /// compares the id against its own live PTY-socket ids and decides "owned,
    /// and not by me" locally, without ever attaching to that agent.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub input_owner: Option<String>,
    /// The raw `User-Agent` of the device behind [`Self::input_owner`], when it
    /// sent one. Stamped by the same overlay, so a page with no socket of the
    /// row can still name who drives it.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub input_owner_device: Option<String>,
}

/// Everything the browser needs to write a DROPPED file's path into one pane:
/// the form the path takes, and the CLI that will read it.
///
/// The two are published together, never separately, because they answer to the
/// same question (which CLI is on the other end of this paste) and mixing sources
/// would describe a CLI that is not there. A pane resolves ONE of these and reads
/// both halves out of it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct DropPasteView {
    /// The paste form, normalized to a name [`crate::config::WebDragDropPaste`]
    /// recognizes (a misspelled config value resolves to `"bare"` here, having
    /// already been warned about once at load).
    pub form: String,
    /// The file name of the command being run, which identifies the CLI receiving
    /// the paste and keys the browser's measured per-CLI paste-length table.
    ///
    /// Deliberately not the provider's block name: a provider's name and the
    /// command it runs are independent, so `[providers.myagent] command =
    /// "codex"` is a real Codex and `[providers.codex] command =
    /// "something-else"` is not, and keying by the name gets both wrong. See
    /// [`crate::config::ProviderCommandConfig::command_file_name`] for why it is
    /// the file name and not the whole string.
    pub command_name: String,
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
    /// Whether git calls the file binary, so it has no line counts.
    pub binary: bool,
    /// True when the repository excludes this path from diffs (`-diff` in a
    /// `.gitattributes`). Like a binary it has no line counts; unlike a binary
    /// it is text the editor opens and diffs perfectly well, so the browser
    /// must not report the two the same way.
    pub diff_excluded: bool,
    /// Where a rename came from, so a browser can tell that the source
    /// directory's listing moved too. Omitted for every other status, which
    /// leaves the payload every other consumer reads exactly as it was.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub renamed_from: Option<String>,
    /// Present only on a row that stands for a whole folder, as
    /// `"kind": "directory", "file_count": N` or `"kind": "nested_repository"`.
    /// Absent on an ordinary file row, so a client that predates folding
    /// reads every file row exactly as before and a folder row as a path.
    #[serde(flatten)]
    pub folder: Option<FolderView>,
}

/// What a folder row stands for on the wire. See
/// [`crate::model::ChangedFileKind`] for what folds and why.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum FolderView {
    /// A folder standing for `file_count` files at any depth. The other two
    /// fields are omitted when there is nothing to say: `nested_repositories`
    /// when there are none, `fingerprint` when the folder was too large to
    /// fingerprint (a staged one's comes from the index). The fingerprint
    /// travels as hex text, because a 64-bit number does not survive a
    /// JavaScript number.
    Directory {
        /// How many files the folder stands for, at any depth.
        file_count: usize,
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
        /// The bare repositories inside the folder (worktree-relative paths),
        /// whose files are counted in `file_count` but kept by a delete.
        /// Omitted when there are none.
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
}

impl FolderView {
    /// The wire form of a row's kind, `None` for an ordinary file.
    pub fn from_kind(kind: &crate::model::ChangedFileKind) -> Option<Self> {
        match kind {
            crate::model::ChangedFileKind::File => None,
            crate::model::ChangedFileKind::Directory(contents) => Some(Self::Directory {
                file_count: contents.file_count,
                nested_repositories: contents.nested_repositories,
                linked_worktrees: contents.linked_worktrees,
                fingerprint: contents.fingerprint.map(|print| format!("{print:016x}")),
                nested_repositories_not_staged: contents.repositories_not_staged,
                linked_worktrees_not_staged: contents.worktrees_not_staged,
                bare_repositories: contents.bare_repositories.clone(),
                files_in_bare_repositories: contents.files_in_bare_repositories,
                repositories_inside: contents.repositories_inside.clone(),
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
    /// True for the entry that IS the row's root process. The breakdown
    /// includes the root so it sums to the row total; this marks it so it does
    /// not read as a phantom duplicate of the row above.
    pub is_root: bool,
}

/// One resource-monitor row projected for web clients (`GET /api/v1/resources`).
///
/// Deliberately a separate type from [`crate::worker::ResourceStats`]: that is
/// the engine's sampling type, this is the wire contract, and the browser joins
/// a row to the spine by `id` rather than by parsing `label`.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct ResourceStatsView {
    /// The spine id to join on: a tab id for `agent`, a terminal id for
    /// `terminal`. Absent for the `dux` and `total` rows, which describe no
    /// single spine entity.
    pub id: Option<String>,
    /// One of `dux`, `agent`, `terminal`, `total`.
    pub kind: String,
    /// Human-readable description. Display only; never parse it.
    pub label: String,
    /// The root process's id, when the row has one.
    pub pid: Option<u32>,
    /// A percentage of the whole machine, in the cores dux can use: 100 is
    /// every core fully busy. It can read past 100 (a fractional CPU quota is
    /// rounded down to whole cores, short bursts under a quota go over, and
    /// sampling adds noise), so no surface may clamp it.
    pub cpu_percent: f32,
    /// The resident memory of the whole tree, in bytes.
    pub rss_bytes: u64,
    /// How many processes the tree holds.
    pub process_count: usize,
    /// The processes in the tree, the root included.
    pub children: Vec<ProcessInfoView>,
    /// Whether the breakdown carries information beyond the row itself, i.e.
    /// whether the client should offer an expand affordance. Computed by core
    /// (`ResourceStats::has_breakdown`) rather than re-derived from
    /// `children.length` in the browser, so the two surfaces cannot drift on
    /// the rule: `children` always contains the root, so the threshold is
    /// `> 1`, and a leaf's lone entry is not a breakdown.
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
    /// `GET /api/v1/workspace`, pushed on `/ws/events`, and read by the thin
    /// per-resource endpoints. It is the one projection of those three fields,
    /// so the REST read and the change-detection that emits
    /// `projects.changed`/`sessions.changed` share one source of truth.
    pub fn spine(&self) -> SpineView {
        // Group extra tabs by session id in ONE pass (O(total tabs)) so each
        // per-session projection costs only its own tab count, instead of every
        // `project_session` re-scanning the whole `agent_tabs` map (O(S * T)).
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
                .map(ProjectView::from_project)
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
            sidebar: crate::sidebar::build_sidebar(
                &self.projects,
                &self.sessions,
                &self.project_ids_with_terminals(),
                self.config.ui.empty_project_separator_min_projects,
            ),
        }
    }

    /// Project one companion terminal into its [`TerminalView`]. Shared by both
    /// build sites so their field set (and the `updated_at` derivation) can never
    /// drift.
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
            // A terminal is Working when it is streaming output OR a foreground app
            // is running in it (see `terminal_is_working`); typing takes precedence.
            working: self.terminal_is_working(id),
            typing: self.is_typing(id),
            foreground_cmd: t.foreground_cmd.clone(),
            sort_order: row.map_or(t.sort_order, |(_, row)| row.sort_order),
            list_after: row.and_then(|(_, row)| row.list_after.clone()),
            row: row.map(|(row_id, row)| TerminalRowPlaceView {
                id: row_id.to_string(),
                tab_index: row.tabs.iter().position(|tab| tab == id).unwrap_or(0),
                tab_count: row.tabs.len(),
            }),
            created_at: t.created_at.to_rfc3339(),
            // The wall-clock time of the last activity, recorded when it
            // happened, so the same activity reads the same on every rebuild,
            // in `created_at`'s RFC 3339 representation. No activity yet →
            // fall back to the spawn time.
            updated_at: self
                .terminal_activity_at
                .get(id)
                .unwrap_or(&t.created_at)
                .to_rfc3339(),
        }
    }

    /// EVERY companion terminal as one flat, owner-bearing [`TerminalView`] list,
    /// ordered by the manual `sort_order`. The single terminal projection: there
    /// is no per-owner variant to forget to extend.
    ///
    /// The order is the same global `sort_order` ascending the two nested
    /// projections produced within their own groups, and both surfaces re-apply
    /// the active sort mode over this base, so flattening changes nothing the
    /// user sees.
    fn terminal_views(&self) -> Vec<TerminalView> {
        let mut terminals: Vec<TerminalView> = self
            .companion_terminals
            .iter()
            .map(|(id, t)| self.terminal_view(id, t))
            .collect();
        sort_terminal_views(&mut terminals);
        terminals
    }

    /// Every terminal owned by `owner`, in the same order
    /// as the flat [`Engine::terminal_views`].
    ///
    /// The flat, owner-tagged collection is what the browser receives. The thin
    /// REST reads nest a terminal inside its owner instead, and re-nest through
    /// this, which is why it is public.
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

    /// The set of project ids that own at least one live project terminal. Feeds
    /// the sidebar split so a project with a live terminal never sinks below the
    /// "no agents" separator.
    pub(crate) fn project_ids_with_terminals(&self) -> std::collections::HashSet<String> {
        self.companion_terminals
            .values()
            .filter_map(|t| match t.owner.as_ref() {
                crate::model::TerminalOwnerRef::Project(pid) => Some(pid.to_string()),
                // Neither a session terminal nor a standalone terminal keeps a
                // project row above the "no agents" separator: the first belongs
                // to an agent the project already lists, and the second belongs
                // to no project at all.
                crate::model::TerminalOwnerRef::Session(_)
                | crate::model::TerminalOwnerRef::Standalone => None,
            })
            .collect()
    }

    /// Project a single session into its [`SessionView`], looking up its PR
    /// status, output, and streaming flag exactly as [`Engine::spine`] does, so
    /// the per-session REST read (`GET /api/v1/sessions/:id`) can project ONLY
    /// the requested session instead of building the whole spine.
    ///
    /// A session does not carry its terminals: they live in the spine's one
    /// flat [`SpineView::terminals`] collection, each tagged with its owner.
    fn project_session(
        &self,
        s: &AgentSession,
        extra_tabs: &[&crate::model::AgentTab],
    ) -> SessionView {
        // The sidebar-facing status ORs over any live tab; the persisted
        // `desired_running` intent stays agent-level and is never touched here.
        // Tab ids come from the precomputed `extra_tabs` slice plus the slot id,
        // never from `tab_ids_for_session`, which rescans the whole `agent_tabs`
        // map and would cost O(sessions * tabs) per spine build.
        let has_output = std::iter::once(s.slot_tab_id())
            .chain(extra_tabs.iter().map(|t| TabIdRef::new(&t.id)))
            .any(|id| {
                self.providers
                    .get(id)
                    .is_some_and(super::pty::PtyClient::has_output)
            });
        let working = std::iter::once(s.slot_tab_id())
            .chain(extra_tabs.iter().map(|t| TabIdRef::new(&t.id)))
            .any(|id| self.is_agent_streaming(id.as_str()));
        // Typing rolls up any-tab too, and is disjoint from `working` (which
        // excludes typing). Uses the shared any-tab rollup so the sidebar row and
        // the per-session read agree.
        let typing = self.session_is_typing(&s.id);
        // Attention rolls up any-tab, exactly like `working`: the sidebar row
        // marks the agent if any of its tabs (session-slot or extra) is flagged.
        let needs_attention = std::iter::once(s.slot_tab_id())
            .chain(extra_tabs.iter().map(|t| TabIdRef::new(&t.id)))
            .any(|id| self.tab_needs_attention(id.as_str()));
        let tabs = self.strip_tab_views(s, extra_tabs);
        let conversation = if crate::config::provider_config(&self.config, &s.provider)
            .supports_session_resume()
        {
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
            has_output,
            working,
            typing,
            needs_attention,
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
        AgentTabView {
            // The wire keeps plain strings: an id leaving the engine is bytes a
            // browser stores, not an id dux is still reasoning about.
            id: id.as_str().to_string(),
            provider: provider.as_str().to_string(),
            order,
            created_at_ms: self.tab_created_ms(s, id),
            working: self.is_agent_streaming(id.as_str()),
            typing: self.is_typing(id.as_str()),
            needs_attention: self.tab_needs_attention(id.as_str()),
            has_output: self
                .providers
                .get(id)
                .is_some_and(super::pty::PtyClient::has_output),
            has_live_process: self.providers.contains_key(id),
            last_run_failed: self.tab_last_run_failed(id.as_str()),
            last_run_verdict: self.tab_run_verdict(id.as_str()).map(TabRunVerdictView::of),
            // Read off the live process's launch: both halves come from the one
            // recorded entry, never topped up from current config, because an
            // edit after the launch does not reach a running process.
            drop_paste: self.launched_drop_paste.get(id).map(|l| DropPasteView {
                form: l.form.as_str().to_string(),
                command_name: l.command_name.clone(),
            }),
            // Always `None` from the engine: input ownership lives in the web
            // layer's per-PTY-socket registry, which overlays it onto the built
            // spine (see the field doc).
            input_owner: None,
            input_owner_device: None,
        }
    }

    /// Project ONLY the session with `id` into a [`SessionView`], or `None` if no
    /// such session exists. Serves `GET /api/v1/sessions/:id` without building the
    /// whole projects/sessions/sidebar spine just to find one session.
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

    /// How a drop pastes into each provider, by provider name.
    ///
    /// What CONFIG says, and nothing else. A live process never writes here:
    /// what a tab launched with is published on the SPINE, per tab, because
    /// that is what a launch and a termination refresh. Folding launched
    /// entries in here collapsed a per-tab answer onto a per-provider key
    /// (two sibling tabs of one provider could not both be right) AND left
    /// the browser's copy stale for the life of the process.
    fn provider_drop_paste(&self) -> BTreeMap<String, DropPasteView> {
        self.config
            .providers
            .commands
            .iter()
            .map(|(name, provider)| {
                (
                    name.clone(),
                    DropPasteView {
                        form: provider.resolved_web_dragdrop_paste().as_str().to_string(),
                        command_name: provider.command_file_name(),
                    },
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
    /// `GET /api/v1/bootstrap`. Delivered as a one-shot REST read invalidated by
    /// `config.changed`.
    pub fn bootstrap(&self) -> BootstrapView {
        BootstrapView {
            available_providers: self.available_providers(),
            provider_drop_paste: self.provider_drop_paste(),
            macros: self.macro_views(),
            macros_version: crate::wire::macros_version(&self.config.macros),
            welcome_tips: crate::welcome::web_tips(),
            dux_version: crate::display_version().to_string(),
            randomize_agent_names_by_default: self
                .config
                .defaults
                .enable_randomized_pet_name_by_default,
            copy_uncommitted_changes_by_default: self
                .config
                .defaults
                .copy_uncommitted_changes_by_default,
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
            // Normalized rather than passed through: `set_settings` and the raw
            // config editor both put a value in memory without going through
            // `load_config`, so this is the last place to catch a typo.
            compose_bar: self.compose_bar_name(),
            mobile_accessory_bar: self.config.ui.mobile_accessory_bar,
            upload_write_gitignore: self.config.ui.upload_write_gitignore,
            upload_pasted_text_chars: crate::config::normalized_upload_pasted_text_chars(
                self.config.ui.upload_pasted_text_chars,
            ),
            auto_reopen_agents: self.config.ui.auto_reopen_agents,
            attention_grace_seconds: self.config.ui.attention_grace_seconds,
            web_notifications: self.config.capabilities.web_notifications,
            hyperlinks: self.config.capabilities.hyperlinks,
            // The `passthrough` master switch is resolved in, so the browser gets
            // one answer. Browser notifications are not one of its consequences:
            // `web_notifications` is the only switch over those and is published
            // untouched above.
            clipboard_passthrough: self.clipboard_passthrough_name(),
            pr_banner_position: self.pr_banner_position_name(),
            hide_finished_pull_requests: self.config.ui.hide_finished_pull_requests,
            tailscale_mode: self.config.server.tailscale_mode().as_str().to_string(),
            // Always `false` here: `--no-tailscale` is the serving process's own
            // fact, and the bootstrap ROUTE injects it. See the field's doc.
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
            // memory, not the engine's, and the bootstrap ROUTE injects it. See
            // the field's doc.
            pending_first_load: None,
            disable_automated_welcome_screen: self.config.ui.disable_automated_welcome_screen,
            disable_release_notes: self.config.ui.disable_release_notes,
            file_drop_max_bytes: self.config.server.file_drop_max_bytes,
            // The browser runs these as sent: each rule (0 meaning the default,
            // a ceiling, a deadline kept above the beat) is applied here, once,
            // by the function `dux config get` reports too.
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
        let default_provider = self.config.default_provider().as_str().to_string();
        let version = crate::wire::providers_version(&self.config);
        let mut sorted_tabs: Vec<&crate::model::AgentTab> = self.agent_tabs.values().collect();
        sorted_tabs.sort_by(|a, b| {
            a.session_id
                .cmp(&b.session_id)
                .then_with(|| a.sort_order.cmp(&b.sort_order))
                .then_with(|| a.id.cmp(&b.id))
        });

        let providers = self
            .config
            .providers
            .commands
            .iter()
            .map(|(name, cfg)| {
                let shipped = crate::config::shipped_provider_config(name)
                    .map(|stock| ProviderSettingsView::from_config(&stock));
                let built_in = shipped.is_some();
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
                ProviderEntryView {
                    name: name.clone(),
                    built_in,
                    settings: ProviderSettingsView::from_config(cfg),
                    shipped,
                    usage: ProviderUsageView {
                        is_default: default_provider == *name,
                        projects,
                        agents,
                        tabs,
                    },
                }
            })
            .collect();

        ProvidersView {
            default_provider,
            version,
            providers,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::engine::test_support::{sample_project, sample_session, test_engine};
    use crate::ids::SessionIdRef;
    use crate::ids::TabId;
    use crate::model::PrState;

    #[test]
    fn dux_version_is_projected() {
        let (engine, _tmp) = test_engine();
        assert_ne!(engine.bootstrap().dux_version, "");
    }

    #[test]
    fn projects_and_sessions_are_projected_on_the_spine() {
        let (mut engine, _tmp) = test_engine();
        engine.projects.push(sample_project("p1", "/repo"));
        engine.sessions.push(sample_session("s1", "p1", "feature"));

        // Projects and sessions live on the spine projection.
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
                quiet_reason: String::new(),
                no_branch_checked_out: false,
                // The fixture agent runs claude, which resumes per directory.
                conversation_resumes: true,
                recreate: None,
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
        assert!(
            !engine.bootstrap().welcome_tips.is_empty(),
            "welcome_tips should carry the shared web tips"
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

        // Simulate a config reload that introduces a new macro.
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

        // A project with a known leading branch and a stored created_at.
        let mut with = sample_project("p1", "/repo");
        with.leading_branch = Some("trunk".to_string());
        let added = chrono::DateTime::parse_from_rfc3339("2026-02-03T04:05:06+00:00")
            .unwrap()
            .with_timezone(&chrono::Utc);
        with.created_at = Some(added);
        engine.projects.push(with);

        // A project with no detected leading branch and no store row yet.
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

        // No activity yet: updated_at falls back to created_at exactly.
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

        // Tabs: the session-slot tab first (nothing has been reordered), then the extra tab.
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
        // The browser reads `slot_tab_id` instead of comparing a tab id against
        // the session id, so the wire has to carry it, and `tabs[0]` has to be
        // the tab it names. TWIN of the web's `isFirstTab` cases in
        // `lib/agentTabs.test.ts`; keep the two in lockstep.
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

        // Clearing the model field projects back to null.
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
        engine.providers.insert(TabId::new("s1-slot"), client);

        // Before any output, the session is not ready.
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

        // A default Config configures these five providers.
        for provider in ["claude", "codex", "copilot", "opencode", "grok"] {
            assert!(
                boot.available_providers.iter().any(|p| p == provider),
                "available_providers should contain {provider}: {:?}",
                boot.available_providers
            );
        }
        // The list is sorted.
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
                forward_scroll: None,
                web_dragdrop_paste: None,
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
                forward_scroll: None,
                web_dragdrop_paste: None,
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
