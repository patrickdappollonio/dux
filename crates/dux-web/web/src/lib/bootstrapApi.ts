// Client for GET /api/v1/bootstrap (server-projected config and runtime capabilities).

import type { DropPasteProfile } from "./fileDrop"
import { type GithubHosts, normalizeGithubHosts } from "./cloneDirName"
import type { FlatSortKey } from "./flatList"
import type { Prose } from "./prose"
import type { MacroView } from "./types"
import { type AnswerRead, ReplyError, answerRead, replyErrorAs } from "./jsonRequest"
import { jsonBodyOr, send } from "./reply"

// Mirrors the server's snake_case bootstrap JSON; optional fields may be omitted by older servers.
export interface Bootstrap {
  available_providers: string[]
  /** The sentence warning that a provider's command is not installed or was not detected, by provider; absent for one that was found. */
  provider_warnings?: Record<string, Prose>
  /** The quiet sentence for a provider whose CLI is too old for dux to keep each tab's conversation, by provider; shown with the provider's details, never as a warning. */
  provider_notes?: Record<string, Prose>
  /** Per-provider fallback drop-paste profile for panes without a live process; absent resolves to "bare". */
  provider_drop_paste?: Record<string, DropPasteProfile>
  macros: MacroView[]
  /** Optimistic-concurrency token sent back on whole-list macro saves. */
  macros_version?: string
  welcome_tips: string[]
  /** Display version ('vX.Y.Z' or 'development'). */
  dux_version: string
  randomize_agent_names_by_default: boolean
  /** Absent on older servers; defaults to true. */
  copy_uncommitted_changes_by_default?: boolean
  /** True when GitHub integration is enabled and `gh` is usable. */
  gh_available: boolean
  /** Raw `config.ui.github_integration` flag (false means disabled, distinct from `gh_available`). */
  github_integration: boolean
  /** Configured GitHub hosts for clone-dialog folder suggestions; defaults to github.com alone. */
  github_hosts?: GithubHosts
  copy_on_select: boolean
  /** A plain mouse drag selects while the program tracks the mouse; defaults to true. */
  drag_selects_text?: boolean
  /** Prepended ahead of the bundled font stack; defaults to "". */
  terminal_font_family?: string
  /** Terminal font size in px (8..=32); defaults to 14. */
  terminal_font_size?: number
  /** "auto", "always", or "never"; absent or unknown falls back to "auto" via `composeBarMode`. */
  compose_bar?: string
  /** Defaults to true. */
  mobile_accessory_bar?: boolean
  /** Writes `.gitignore` (`*`) in the agent upload directory; defaults to true. */
  upload_write_gitignore?: boolean
  /** Paste-to-file threshold on agent panes only (not terminals); 0 or absent disables. */
  upload_pasted_text_chars?: number
  /** Defaults to false. */
  auto_reopen_agents?: boolean
  /** Seconds attention cues persist after tab focus; 0 clears immediately, absent is 3. */
  attention_grace_seconds?: number
  /** How many times in all each hint toast shows; 0 never, absent is 12. */
  hint_toast_limit?: number
  /** Defaults to true (still gated on browser permission and background tab). */
  web_notifications?: boolean
  /** OSC 8 http/https hyperlinks in web terminals; defaults to true. */
  hyperlinks?: boolean
  /** Effective OSC 52 clipboard mode with `capabilities.passthrough` already resolved; absent is "focused". */
  clipboard_passthrough?: "focused" | "always" | "off"
  /** "bottom" places the PR lane below the terminal; anything else places it above. */
  pr_banner_position: "top" | "bottom"
  /** Absent is false. */
  hide_finished_pull_requests?: boolean
  /** Server-persisted agent list sort mode; defaults to "active". */
  agent_sort?: FlatSortKey
  agent_scrollback_lines: number
  show_changes_pane: boolean
  /** Canonical `[server] tailscale` ("auto" | "yes" | "no"); defaults to "auto". */
  tailscale_mode?: string
  /** True when started with `--no-tailscale`, overriding saved mode for this run. */
  tailscale_forced_no?: boolean
  always_show_tab_strip: boolean
  /** TUI-only setting shown in Preferences; defaults to false. */
  tab_reaches_agent?: boolean
  /** TUI-only setting shown in Preferences; defaults to false. */
  nerd_font_icons?: boolean
  /** TUI-only setting ("auto" | "on" | "off") shown in Preferences; defaults to "auto". */
  extended_keys?: string
  global_env: Record<string, string>
  /** Optimistic-concurrency token for global-env saves. */
  global_env_version?: string
  /** Base auto-clear window scaled across all tones in `lib/notify.ts`; 0 disables auto-clear, absent is 6. */
  status_clear_seconds: number
  /** Server-clamped shutdown grace (seconds); falls back to `DEFAULT_SHUTDOWN_TIMEOUT_SECONDS`. */
  shutdown_timeout_seconds?: number
  /** Operator display name (`config.server.title`); absent/blank resolves to "dux". */
  title?: string
  /** Operator favicon tint or empty for the default duck (`applyFavicon`). */
  favicon?: string
  /** Per-agent tab cap including the session slot; falls back to `DEFAULT_AGENT_TABS_MAX`. */
  agent_tabs_max?: number
  /** Defaults to true. */
  attention_indicator?: boolean
  /** Terminal bell triggers attention when `attention_indicator` is true; defaults to true. */
  attention_on_bell?: boolean
  /** Global fallback provider for projects without an override; defaults to "claude". */
  global_default_provider?: string
  /** Optimistic-concurrency token for `PUT /api/v1/providers`. */
  providers_version?: string
  /** Server-projected welcome screen copy (distinct from `welcome_tips`); may be undefined. */
  welcome_screen?: WelcomeScreenView
  website_url?: string
  /** Startup first-load screen held server-side until `dismissFirstLoad`. */
  pending_first_load?: PendingFirstLoad | null
  /** Suppresses automatic first-run welcome only (not the app menu); defaults to false. */
  disable_automated_welcome_screen?: boolean
  /** Suppresses automatic what's-new only (not the app menu); defaults to false. */
  disable_release_notes?: boolean
  /** Per-file drop cap in bytes; 0 or absent disables file drop. */
  file_drop_max_bytes?: number
  /** Visible-time wait before offering Reconnect on an open socket without a screen. */
  replay_wait_seconds?: number
  reconnect_backoff_cap_seconds?: number
  /** Consecutive reconnect attempts before giving up; 0 retries indefinitely. */
  reconnect_attempts?: number
  reconnect_attempt_timeout_seconds?: number
  changes_request_timeout_seconds?: number
  new_agent_request_timeout_seconds?: number
  heartbeat_seconds?: number
  /** Visible-time wait for a heartbeat reply before reconnecting. */
  heartbeat_deadline_seconds?: number
}

/** Number is server-supplied rather than derived from array index. */
export interface WelcomeStepView {
  number: number
  title: string
  detail: string
}

/** Plain text welcome content (no Markdown). */
export interface WelcomeScreenView {
  tagline: string
  paragraphs: string[]
  steps: WelcomeStepView[]
}

/** Plain text release notes trimmed server-side (no Markdown). */
export interface ReleaseNotesView {
  version: string
  headline: string
  paragraphs: string[]
  sections: string[]
  html_url: string
}

/** `notes` is present iff `screen === "whats_new"`. */
export interface PendingFirstLoad {
  screen: "welcome" | "whats_new"
  notes?: ReleaseNotesView | null
}

/** Fallback per-agent tab cap; matches `dux_core::config::DEFAULT_AGENT_TABS_MAX` in `crates/dux-core/src/config.rs`. */
export const DEFAULT_AGENT_TABS_MAX = 20

/** Fallback shutdown grace (seconds); matches `dux_core::config::DEFAULT_SHUTDOWN_TIMEOUT_SECONDS` in `crates/dux-core/src/config.rs`. */
export const DEFAULT_SHUTDOWN_TIMEOUT_SECONDS = 30

/** Failed bootstrap fetch; `status` is 0 on transport failures with no HTTP response. */
export class BootstrapFetchError extends ReplyError {
  constructor(message: string, status: number, read: AnswerRead = answerRead(null)) {
    super(message, status, read)
    this.name = "BootstrapFetchError"
  }
}

export async function fetchBootstrap(): Promise<Bootstrap> {
  const outcome = await send<Bootstrap>("GET", "/api/v1/bootstrap", { change: false })
  const bootstrap = jsonBodyOr(
    outcome,
    replyErrorAs((message, status, read) => new BootstrapFetchError(message, status, read)),
  )
  // Degraded once, here, so nothing downstream meets a kind it cannot read.
  if (bootstrap.github_hosts !== undefined) {
    bootstrap.github_hosts = normalizeGithubHosts(bootstrap.github_hosts)
  }
  return bootstrap
}
