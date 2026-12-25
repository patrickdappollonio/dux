// Preferences modal descriptors (`CustomizeWebappDialog.tsx`); descriptions
// mirror `config_schema()` in `crates/dux-tui/src/config.rs` (curated safe subset).

import type { Bootstrap } from "./bootstrapApi"
import { isApplePlatform } from "./platform"
import {
  MAX_TERMINAL_FONT_SIZE,
  MIN_TERMINAL_FONT_SIZE,
} from "./terminalFont"
import { primaryModifierLabel } from "./termkeys"

/** Which surface a setting affects; `signin` is the shared web login
 * gate rather than a per-surface preference. */
export type SettingSurface = "signin" | "web" | "both" | "tui"

export type SettingControl =
  | { kind: "bool" }
  | { kind: "number"; min: number; max: number; zeroMeaning?: string; unit?: string }
  | { kind: "enum"; options: { value: string; label: string }[] }
  /** Like "enum", but the options resolve at render time from a live `Bootstrap`
   * field, so the client cannot offer a provider the server has not configured. */
  | { kind: "enum-dynamic"; source: "available_providers" }
  | { kind: "favicon" }
  | { kind: "text"; maxLen: number }
  /** Password fields and strength meter; held outside generic form state
   * and submitted only through the `"password"` write target. */
  | { kind: "password" }

export type SettingValue = boolean | number | string

export interface SettingDescriptor {
  /** Dotted config key, e.g. "ui.status_clear_seconds" or "server.title". */
  key: string
  /** Short human label shown as the row's primary text. */
  label: string
  /** One or two sentences of prose, shown muted under the label. */
  description: string
  /** Where the setting applies, shown on the row's small line. */
  surface: SettingSurface
  /** The side-list topic the row is filed under. */
  topic: SettingTopic
  control: SettingControl
  default: SettingValue
  /** Which write path Save uses for this row. Three targets are bespoke because
   * their fields are not plain config writes:
   * - `"changesPane"`: the store keeps an optimistic override for it (the
   *   Changes menu toggles it live too), so the row is wired to
   *   `changesPaneVisible()`/`setChangesPaneVisibility`.
   * - `"github"`: flipping it arms or disarms the PR-sync poll and clears
   *   cached statuses, which lives behind the dedicated endpoint. That endpoint
   *   is a blind read-and-flip, so `buildWrites` must emit the row only when it
   *   changed; writing unconditionally inverts the setting.
   * - `"tailscale"`: the endpoint also moves the running listener, which only
   *   the serve loop can do. It carries an explicit value, so skipping an
   *   unchanged row is an optimization here rather than correctness.
   * - `"password"`: the server hashes it, checks it against the minimums,
   *   needs the current one to change it, and signs every browser out, so it
   *   goes to the auth endpoint and is never part of the settings PATCH or a
   *   reset. */
  writeTarget: "settings" | "identity" | "changesPane" | "github" | "tailscale" | "password"
  /** Bool rows whose config field is inverted relative to the positive label;
   * `read` returns the shown value and `buildWrites` flips it before the wire. */
  inverted?: boolean
  /** True when a running terminal app reads the saved value at once, from the
   * engine the save writes to, rather than at its next config reload. */
  liveInTerminalApp?: boolean
  /** Reason the current server run cannot apply changes until restart, or
   * `null`; locked rows stay editable and save for the next run. */
  lockedBy?: (b: Bootstrap) => string | null
  /** Reads the current value from `Bootstrap` (falling back to `default`).
   * For `"changesPane"`, the dialog uses `changesPaneVisible()` in `store.ts`. */
  read: (b: Bootstrap) => SettingValue
  /** False when this server does not publish the field and `read` falls back
   * to something other than `default`: the row then counts as unchanged. */
  published?: (b: Bootstrap) => boolean
}

/** What a row is about, which is what the dialog's side list groups by. */
export type SettingTopic = "look" | "typing" | "attention" | "agents" | "network" | "tui"

/** The topics in the order the side list shows them. */
export const SETTING_TOPICS: { id: SettingTopic; label: string }[] = [
  { id: "look", label: "Appearance" },
  { id: "typing", label: "Typing and touch" },
  { id: "attention", label: "Attention and messages" },
  { id: "agents", label: "New agents and startup" },
  { id: "network", label: "Sign-in and network" },
  { id: "tui", label: "Terminal app" },
]

/** Where a row's setting applies, as the row's small line says it. */
export const SURFACE_LABEL: Record<SettingSurface, string> = {
  signin: "Every browser",
  web: "Web",
  both: "Web and terminal app",
  tui: "Terminal app",
}

// Mirror the server-side clamp ceilings in `crates/dux-core/src/config.rs`;
// they bound the number inputs for UX only and the server re-clamps.
const MAX_STATUS_CLEAR_SECONDS = 3_600
const MAX_ATTENTION_GRACE_SECONDS = 300
const MAX_HINT_TOAST_LIMIT = 1_000
/** `DEFAULT_HINT_TOAST_LIMIT` in `crates/dux-core/src/hints.rs`. */
export const DEFAULT_HINT_TOAST_LIMIT = 12
// The floor is deliberately not the input's `min`: 0 switches the behaviour
// off, and the server raises anything between 1 and the floor.
const MAX_UPLOAD_PASTED_TEXT_CHARS = 100_000
const MIN_UPLOAD_PASTED_TEXT_CHARS = 200
const DEFAULT_UPLOAD_PASTED_TEXT_CHARS = 4_000

/** The drag-selects row's help, naming this platform's force-selection modifier. */
export function dragSelectsTextDescription(isMac: boolean): string {
  const modifier = isMac ? "Option" : "Shift"
  return `When a program in the web terminal uses the mouse, a plain drag selects text, and a click still reaches the program when you let go of the button. Hold ${modifier} while you drag to send the drag to the program. Off, a drag goes to the program and ${modifier} with a drag selects text.`
}

/** The long-paste help names the paste-as-text chord (`forcesTextPaste`), which
 * is fixed rather than a binding, with the modifier of the machine the page runs on. */
export function uploadPastedTextDescription(isMac: boolean): string {
  return `Paste more than this many characters into an agent and dux saves the text as a .txt file in the upload folder and pastes that file's path instead, into the message box on a phone or straight at the prompt otherwise. An agent's context window is finite, but it can read a document when it needs to, so a path costs it almost nothing while a wall of text costs the window either way. To paste text as text just this once, hold ${primaryModifierLabel(isMac)} and Shift while you press V. Never applies to a terminal, where a long paste is usually a command. Anything between 1 and ${MIN_UPLOAD_PASTED_TEXT_CHARS} is raised to ${MIN_UPLOAD_PASTED_TEXT_CHARS}; use 0 to switch it off.`
}

export const SETTINGS: SettingDescriptor[] = [
  {
    key: "server.auth.password",
    label: "Password",
    description:
      "Asked of every browser that reaches dux from where `[server.auth] require` says it applies. dux keeps only an Argon2 hash in `config.toml`; anyone who can read that file can still try to guess the password offline, so use a long one you use nowhere else. Changing it signs every browser out, this one included.",
    surface: "signin",
    topic: "network",
    control: { kind: "password" },
    default: "",
    writeTarget: "password",
    // Write-only: the server never sends a password back, not even its hash.
    read: () => "",
  },
  {
    key: "server.title",
    label: "Instance name",
    description:
      "The display name for this dux instance. Shown as the browser tab title and the sidebar wordmark. Set a distinct value per instance (e.g. \"dux #1\" or \"dux (prod)\") to tell several dux tabs apart at a glance.",
    surface: "web",
    topic: "look",
    control: { kind: "text", maxLen: 200 },
    default: "dux",
    writeTarget: "identity",
    read: (b) => b.title ?? "dux",
  },
  {
    key: "server.favicon",
    label: "Favicon",
    description:
      "A tint color for the browser tab favicon, so several dux tabs are easy to tell apart at a glance.",
    surface: "web",
    topic: "look",
    control: { kind: "favicon" },
    default: "",
    writeTarget: "identity",
    read: (b) => b.favicon ?? "",
  },
  {
    key: "ui.show_changes_pane",
    label: "Show the Changes pane",
    description:
      "Shows the right-hand Changes pane (the changed-files list). Hiding it from the Changes menu or showing it from the header button saves this same preference, so this row and those controls always agree. The one exception is the computer layout on a window too narrow for the pane, where it starts closed and opening or closing it saves nothing.",
    surface: "web",
    topic: "look",
    control: { kind: "bool" },
    default: true,
    writeTarget: "changesPane",
    read: (b) => b.show_changes_pane ?? true,
  },
  {
    key: "ui.copy_on_select",
    label: "Copy on select",
    description:
      "Selecting text in the web terminal automatically copies it to the clipboard (X11-style highlight-to-copy).",
    surface: "web",
    topic: "typing",
    control: { kind: "bool" },
    default: true,
    writeTarget: "settings",
    read: (b) => b.copy_on_select ?? true,
  },
  {
    key: "ui.drag_selects_text",
    label: "Drag selects text",
    description: dragSelectsTextDescription(isApplePlatform()),
    surface: "web",
    topic: "typing",
    control: { kind: "bool" },
    default: true,
    writeTarget: "settings",
    read: (b) => b.drag_selects_text ?? true,
  },
  {
    key: "ui.terminal_font_family",
    label: "Terminal font",
    description:
      "Name a font installed on THIS device (e.g. \"Fira Code\" or \"Cascadia Code\") to use in the web terminal. It is placed ahead of dux's bundled terminal font, so the bundled font still fills in any glyph (box drawing, blocks, braille, arrows) your chosen font lacks. Leave blank to use only the bundled font.",
    surface: "web",
    topic: "look",
    control: { kind: "text", maxLen: 200 },
    default: "",
    writeTarget: "settings",
    read: (b) => b.terminal_font_family ?? "",
  },
  {
    key: "ui.terminal_font_size",
    label: "Terminal font size",
    description: "The web terminal's font size, in pixels.",
    surface: "web",
    topic: "look",
    control: {
      kind: "number",
      min: MIN_TERMINAL_FONT_SIZE,
      max: MAX_TERMINAL_FONT_SIZE,
      unit: "px",
    },
    default: 14,
    writeTarget: "settings",
    read: (b) => b.terminal_font_size ?? 14,
  },
  {
    key: "ui.compose_bar",
    label: "Touch compose bar",
    description:
      "On a touch device, adds a compose box below the terminal keys: type with your keyboard's autocorrect and swipe input, then Send delivers the message and presses Enter. Without it, tapping the terminal types directly into it. Automatic follows your browser's report of whether you point with a finger, which (unlike a screen-size rule) does not change when you rotate a tablet. It cannot tell a tablet with a keyboard case from one without, so choose Always or Never if your device is one dux guesses wrong.",
    surface: "web",
    topic: "typing",
    control: {
      kind: "enum",
      options: [
        { value: "auto", label: "Automatic" },
        { value: "always", label: "Always" },
        { value: "never", label: "Never" },
      ],
    },
    default: "auto",
    writeTarget: "settings",
    read: (b) => b.compose_bar ?? "auto",
  },
  {
    key: "ui.mobile_accessory_bar",
    // The key stays `mobile_accessory_bar` for config compatibility while
    // the copy says touch: the keys follow the pointer, not the layout.
    label: "Touch terminal keys",
    description:
      "On a touch device, shows the terminal-keys bar (Esc, Tab, Ctrl, Alt and the arrows) above the compose box, in the wide layout as well as on a phone. Hide it to give those rows to the terminal; bring it back from the keys button in a phone's action cluster, from the Input group of the pane's ⋯ menu on a computer, or from this Preferences dialog.",
    surface: "web",
    topic: "typing",
    control: { kind: "bool" },
    default: true,
    writeTarget: "settings",
    read: (b) => b.mobile_accessory_bar ?? true,
  },
  {
    key: "ui.upload_write_gitignore",
    label: "Hide dropped and pasted files from git",
    description:
      "Files you drop or paste onto an agent are saved inside its worktree, so git would otherwise show them as untracked changes. This keeps a .gitignore in that upload folder so they stay invisible. Turn it off if you mean to commit what you hand the agent. An existing .gitignore is never touched.",
    surface: "web",
    topic: "typing",
    control: { kind: "bool" },
    default: true,
    writeTarget: "settings",
    read: (b) => b.upload_write_gitignore ?? true,
  },
  {
    key: "ui.upload_pasted_text_chars",
    label: "Save long pastes as a file",
    description: uploadPastedTextDescription(isApplePlatform()),
    surface: "web",
    topic: "typing",
    control: {
      kind: "number",
      min: 0,
      max: MAX_UPLOAD_PASTED_TEXT_CHARS,
      zeroMeaning: "Never; always paste text as text",
      unit: "characters",
    },
    default: DEFAULT_UPLOAD_PASTED_TEXT_CHARS,
    writeTarget: "settings",
    // Absent means off rather than the shipped default: an older server
    // publishes nothing here and `TerminalPane` reads that as 0.
    read: (b) => b.upload_pasted_text_chars ?? 0,
    published: (b) => b.upload_pasted_text_chars !== undefined,
  },
  {
    key: "capabilities.web_notifications",
    label: "Desktop notifications",
    description:
      "Bridges an agent's notification sequences to a browser desktop notification while this tab is backgrounded. Still gated on the browser's own notification permission.",
    surface: "web",
    topic: "attention",
    control: { kind: "bool" },
    default: true,
    writeTarget: "settings",
    read: (b) => b.web_notifications ?? true,
  },
  {
    key: "ui.status_clear_seconds",
    label: "Status message auto-clear",
    description:
      "Seconds before a success/info status toast auto-clears. Warnings stay up three times as long and errors four times as long, so this one number moves all of them. Set it to 0 to keep status toasts on screen until you dismiss them.",
    surface: "both",
    topic: "attention",
    control: {
      kind: "number",
      min: 0,
      max: MAX_STATUS_CLEAR_SECONDS,
      // Neither "like a warning" nor "sticky" names this: a warning retires
      // at three times this window, and sticky messages ignore it entirely.
      zeroMeaning: "Never auto-clear (stays until you dismiss it)",
      unit: "seconds",
    },
    default: 6,
    writeTarget: "settings",
    read: (b) => b.status_clear_seconds ?? 6,
  },
  {
    key: "ui.attention_grace_seconds",
    label: "Attention grace",
    description:
      "Seconds the attention indicators stay visible after you return to dux (the browser tab regains focus, or the TUI's terminal window regains focus), before the focused agent's needs-attention flag clears.",
    surface: "both",
    topic: "attention",
    control: {
      kind: "number",
      min: 0,
      max: MAX_ATTENTION_GRACE_SECONDS,
      zeroMeaning: "Clear the indicator immediately",
      unit: "seconds",
    },
    default: 3,
    writeTarget: "settings",
    read: (b) => b.attention_grace_seconds ?? 3,
  },
  {
    key: "ui.hint_toast_limit",
    label: "Hint toasts",
    description:
      "How many times in all each hint toast is shown, then never again. A hint toast only teaches a gesture, such as holding a key while you drag to select text in a terminal whose program uses the mouse. Each shows at most once per page load, and dux counts them for every browser and device together. Messages that report a result or an error always show.",
    surface: "web",
    topic: "attention",
    control: {
      kind: "number",
      min: 0,
      max: MAX_HINT_TOAST_LIMIT,
      zeroMeaning: "Never show hint toasts",
      unit: "times",
    },
    default: DEFAULT_HINT_TOAST_LIMIT,
    writeTarget: "settings",
    read: (b) => b.hint_toast_limit ?? DEFAULT_HINT_TOAST_LIMIT,
  },
  {
    key: "ui.attention_indicator",
    label: "Show attention indicator",
    description:
      "Shows an indicator when an agent asks you a question, finishes a turn while you are away, or fails. When off, no attention cue is shown on either surface.",
    surface: "both",
    topic: "attention",
    control: { kind: "bool" },
    default: true,
    writeTarget: "settings",
    read: (b) => b.attention_indicator ?? true,
  },
  {
    key: "ui.attention_on_bell",
    label: "Attention on terminal bell",
    description:
      "For an agent whose CLI reports no status, also treats a plain terminal bell as a request for attention. Has no effect when \"Show attention indicator\" is off.",
    surface: "both",
    topic: "attention",
    control: { kind: "bool" },
    default: true,
    writeTarget: "settings",
    read: (b) => b.attention_on_bell ?? true,
  },
  {
    key: "ui.auto_reopen_agents",
    label: "Reopen agents on startup",
    description:
      "When dux starts, agents that were running when it last exited and have auto-reopen enabled are relaunched automatically. Per-project and per-agent switches can opt out.",
    surface: "both",
    topic: "agents",
    control: { kind: "bool" },
    default: false,
    writeTarget: "settings",
    read: (b) => b.auto_reopen_agents ?? false,
  },
  {
    key: "ui.always_show_tab_strip",
    label: "Always show tab strip",
    description:
      "Always shows the agent tab strip and its terminal dock's strip, even when a session has only one tab. Off shows them only once the agent has two or more tabs or two or more terminals.",
    surface: "both",
    topic: "look",
    control: { kind: "bool" },
    default: false,
    writeTarget: "settings",
    read: (b) => b.always_show_tab_strip ?? false,
  },
  {
    key: "ui.pr_banner_position",
    label: "PR banner position",
    description:
      "Where the pull-request status banner sits relative to the agent's terminal.",
    surface: "both",
    topic: "look",
    control: {
      kind: "enum",
      options: [
        { value: "top", label: "Top" },
        { value: "bottom", label: "Bottom" },
      ],
    },
    default: "top",
    writeTarget: "settings",
    read: (b) => b.pr_banner_position ?? "top",
  },
  {
    key: "capabilities.hyperlinks",
    label: "Clickable hyperlinks",
    description: "Renders OSC 8 hyperlinks an agent prints as clickable (http/https only).",
    surface: "both",
    topic: "typing",
    control: { kind: "bool" },
    default: true,
    writeTarget: "settings",
    read: (b) => b.hyperlinks ?? true,
  },
  {
    key: "ui.hide_finished_pull_requests",
    label: "Hide finished pull requests",
    description:
      "Hides an agent's merged and closed pull requests while it has an open or draft one showing. They stay under Hidden in the Pull requests dialog. An agent whose pull requests are all finished shows them all, and one you attached is never hidden this way.",
    surface: "both",
    topic: "look",
    control: { kind: "bool" },
    default: false,
    writeTarget: "settings",
    liveInTerminalApp: true,
    read: (b) => b.hide_finished_pull_requests ?? false,
  },
  {
    key: "ui.github_integration",
    label: "GitHub integration",
    description:
      "Syncs pull-request status for your agents in the background using the `gh` CLI, showing a PR pill on branches with an open, merged, or closed pull request. When off, dux stops polling and clears cached PR statuses. Requires `gh` to be installed and authenticated.",
    surface: "both",
    topic: "agents",
    control: { kind: "bool" },
    default: true,
    // NOT "settings": see the writeTarget doc above. Flipping this drives
    // engine-side PR-sync side effects that only the dedicated endpoint has.
    writeTarget: "github",
    read: (b) => b.github_integration ?? true,
  },
  {
    key: "server.tailscale",
    label: "Bind your Tailscale address",
    description:
      "Whether dux also serves on this machine's Tailscale address. \"Auto\" binds it whenever the interface appears and drops it when it goes, so a laptop that roams keeps working. \"Yes\" looks once and keeps whatever it finds. \"No\" never binds it. Changing this applies to the listener that is serving right now, so choosing \"No\" from a browser on your tailnet will close this tab's connection; reopen dux on its other address.",
    surface: "both",
    topic: "network",
    control: {
      kind: "enum",
      options: [
        { value: "auto", label: "Auto" },
        { value: "yes", label: "Yes" },
        { value: "no", label: "No" },
      ],
    },
    default: "auto",
    // NOT "settings": see the writeTarget doc above. Saving the value is
    // only half of it; the other half moves a live listener.
    writeTarget: "tailscale",
    // `--no-tailscale` overrides config for this run; edits still save for next run.
    lockedBy: (b) =>
      b.tailscale_forced_no
        ? "This run of dux was started with `--no-tailscale`, so the Tailscale address stays unbound however this is set. Your choice is saved and used the next time dux starts without that flag."
        : null,
    read: (b) => b.tailscale_mode ?? "auto",
  },
  {
    key: "defaults.enable_randomized_pet_name_by_default",
    label: "Random pet-name default for new agents",
    description:
      "New agent prompts start with a random pet name already filled in. The new-agent dialog still has its own per-open randomize checkbox, seeded from this default.",
    surface: "both",
    topic: "agents",
    control: { kind: "bool" },
    default: false,
    writeTarget: "settings",
    // The bootstrap projects this under a different name from its config key.
    read: (b) => b.randomize_agent_names_by_default ?? false,
  },
  {
    key: "ui.disable_automated_welcome_screen",
    label: "Show the welcome screen on a new install",
    description:
      "Shows a one-time welcome screen the first time dux runs, explaining projects, agents, and worktrees. Turning this off skips it automatically; the app menu's \"Welcome screen…\" still opens it any time.",
    surface: "both",
    topic: "agents",
    control: { kind: "bool" },
    inverted: true,
    default: true,
    writeTarget: "settings",
    read: (b) => !(b.disable_automated_welcome_screen ?? false),
  },
  {
    key: "ui.disable_release_notes",
    label: "Show what's new after an update",
    description:
      "After dux updates to a new version, shows that release's highlights once, fetched from GitHub. Turning this off skips it automatically; the app menu's \"What's new…\" still opens it any time.",
    surface: "both",
    topic: "agents",
    control: { kind: "bool" },
    inverted: true,
    default: true,
    writeTarget: "settings",
    read: (b) => !(b.disable_release_notes ?? false),
  },
  {
    key: "defaults.provider",
    label: "Default provider for new agents",
    description:
      "The global default provider used for new agents in projects that don't set their own project-specific override. A project's own default provider (set in that project's settings) always wins over this one.",
    surface: "both",
    topic: "agents",
    control: { kind: "enum-dynamic", source: "available_providers" },
    default: "claude",
    writeTarget: "settings",
    // Named `global_default_provider` on the bootstrap to stay unambiguous
    // next to the per-project `default_provider` field.
    read: (b) => b.global_default_provider ?? "claude",
  },
  {
    key: "ui.tab_reaches_agent",
    label: "Send Tab to the agent",
    description:
      "In the terminal app, Tab and Shift-Tab are typed into the agent in the center pane instead of moving between panes. Off by default, because Tab has moved between panes since dux's first version. Your pane chords move between panes either way, whatever you have bound them to. The web terminal is unaffected: Tab always reaches the agent there.",
    surface: "tui",
    topic: "tui",
    control: { kind: "bool" },
    default: false,
    writeTarget: "settings",
    read: (b) => b.tab_reaches_agent ?? false,
  },
  {
    key: "ui.nerd_font_icons",
    label: "Nerd Font icons",
    description:
      "In the terminal app, draw icons (the project mark, the standalone star, the pull-request mark, warnings, the header chips) from a Nerd Font instead of plain Unicode. It also draws the first tab's pin, a bell on an agent that needs you and a cross on one that failed, an icon for each kind of status line message, Nerd checkboxes and radio choices, and the markers on the server screen's log lines (what `dux server` prints to a terminal or a log file stays plain). With it on, the terminal app's filled labels get rounded ends: highlighted names, key hints (drawn as keycaps), the pull-request banner, the badge counting the lines below a scrolled terminal, the welcome screen's buttons and step numbers, and the idle screen's tip label. Off by default. It needs a Nerd Font set as your terminal's font, or the icons and the rounded ends show as empty boxes. The web UI draws its own icons and is unaffected.",
    surface: "tui",
    topic: "tui",
    control: { kind: "bool" },
    default: false,
    writeTarget: "settings",
    read: (b) => b.nerd_font_icons ?? false,
  },
  {
    key: "ui.extended_keys",
    label: "Extended keys",
    description:
      "In the terminal app, ask your terminal for the Kitty keyboard protocol (inside tmux, tmux's extended keys) so dux can tell apart keys such as Shift-Enter and Enter, or Ctrl-i and Tab, and Shift-Enter gives agents a new line. Agents and shells still receive classic keys. Automatic asks your terminal first; On skips the question; Off reads keys exactly as a classic terminal sends them. Takes effect the next time the terminal app starts. The web terminal is unaffected.",
    surface: "tui",
    topic: "tui",
    control: {
      kind: "enum",
      options: [
        { value: "auto", label: "Automatic" },
        { value: "on", label: "On" },
        { value: "off", label: "Off" },
      ],
    },
    default: "auto",
    writeTarget: "settings",
    read: (b) => b.extended_keys ?? "auto",
  },
]

/** Every descriptor, in the order the dialog lists them within a topic. */
export function allSettingDescriptors(): SettingDescriptor[] {
  return SETTINGS
}

export function topicSettings(topic: SettingTopic): SettingDescriptor[] {
  return SETTINGS.filter((d) => d.topic === topic)
}
