// HTTP client for the config-mutating operations the palette and dialogs trigger.
// Each request carries the per-connection id so the server can route its status
// toast back to the initiating client, and a non-2xx throws.
//
// The server validates and persists to `config.toml`, then emits `config.changed`
// so every client refetches its bootstrap document.

import { apiFetch, rethrowAuthInterruption } from "./apiFetch"
import { getConnectionId } from "./connection"
import type { SettingValue } from "./settingsDescriptors"
import type { MacroView } from "./types"

/// The refusal of a raw save that would set, change or clear the web password: dux's own
/// fixed sentence, which marks a command with backticks. It reaches the editor as plain text
/// beside parse errors, so the editor tells it by the whole sentence; a mismatch (the server
/// reworded it) only shows it as it came. `fixed_sentences_cross_language.json` pins it to
/// the server's constant.
export const PASSWORD_EDIT_REFUSAL =
  "The web password cannot be set, changed or removed from the config editor, so nothing was written. Change it from Preferences, which asks for the current password, or with `dux config set server.auth.password` on the machine dux runs on, and keep password_hash as it is in this edit."

/// A refusal whose body is the 409 `config_changed` answer becomes a
/// `ConfigChangedError`; anything else is passed through as it was.
function asConfigChanged(e: unknown): unknown {
  if (!(e instanceof Error)) return e
  try {
    const parsed = JSON.parse(e.message) as { error?: unknown; message?: unknown }
    if (parsed.error === "config_changed" && typeof parsed.message === "string") {
      return new ConfigChangedError(parsed.message)
    }
  } catch {
    // Not JSON: an ordinary refusal.
  }
  return e
}

/// A refusal whose body is the 409 `changed` answer of a whole-set save becomes
/// a `SetChangedError`; anything else is passed through as it was.
function asSetChanged(e: unknown): unknown {
  if (!(e instanceof Error)) return e
  try {
    const parsed = JSON.parse(e.message) as { error?: unknown; message?: unknown }
    if (parsed.error === "changed" && typeof parsed.message === "string") {
      return new SetChangedError(parsed.message)
    }
  } catch {
    // Not JSON: an ordinary refusal.
  }
  return e
}

async function send(method: string, path: string, body: unknown): Promise<void> {
  await request(method, path, body)
}

/// `send`, answering the version a whole-set save left the set at, when the
/// server said.
async function sendSet(
  method: string,
  path: string,
  body: unknown,
): Promise<string | undefined> {
  let resp: Response
  try {
    resp = await request(method, path, body)
  } catch (e) {
    throw asSetChanged(e)
  }
  const text = await resp.text().catch(() => "")
  try {
    const parsed = JSON.parse(text) as { version?: unknown }
    return typeof parsed.version === "string" ? parsed.version : undefined
  } catch {
    return undefined
  }
}

async function request(method: string, path: string, body: unknown): Promise<Response> {
  const headers: Record<string, string> = { "content-type": "application/json" }
  const id = getConnectionId()
  if (id) headers["x-connection-id"] = id
  let resp: Response
  try {
    resp = await apiFetch(path, {
      method,
      credentials: "same-origin",
      headers,
      body: JSON.stringify(body),
      // A hung server must not wedge callers that await these writes: a dialog
      // disables its whole form while one is pending.
      signal: AbortSignal.timeout(15_000),
    })
  } catch (e) {
    rethrowAuthInterruption(e)
    throw new Error("Could not reach the server.", { cause: e })
  }
  if (!resp.ok) {
    const detail = (await resp.text().catch(() => "")).trim()
    throw new Error(detail || `request failed (${resp.status})`)
  }
  return resp
}

/// A whole-set save (the macro list, the global environment) met a set that
/// changed since the dialog read it. The server wrote nothing; the message is its sentence.
export class SetChangedError extends Error {
  constructor(message: string) {
    super(message)
    this.name = "SetChangedError"
  }
}

/// The raw config editor's save met a file that changed on disk since the
/// editor read it (a `dux config set`, a blocked address, another editor). The
/// server wrote nothing; the message is its sentence, and the editor offers to
/// reload the file or keep editing.
export class ConfigChangedError extends Error {
  constructor(message: string) {
    super(message)
    this.name = "ConfigChangedError"
  }
}

/// The raw config as the editor opens it, with the proof of what it read that
/// the save must carry back.
export interface RawConfig {
  content: string
  token: string
}

export const configApi = {
  // Replace the entire `[macros]` map; a list that moved past `version` (the
  // bootstrap's `macros_version`) throws `SetChangedError`. Resolves the new version.
  updateMacros: (entries: MacroView[], version?: string) =>
    sendSet("PUT", "/api/v1/macros", { entries, version }),
  // Persist the workspace-wide env map (replace-wholesale), with the same
  // `version` rule against `global_env_version`.
  persistGlobalEnv: (env: Record<string, string>, version?: string) =>
    sendSet("PUT", "/api/v1/global-env", { env, version }),
  // Persist the Changes-pane visibility flag (`config.ui.show_changes_pane`).
  setChangesPaneVisible: (visible: boolean) =>
    send("PUT", "/api/v1/ui/changes-pane", { visible }),
  // Persist the flat agent-list sort mode (`config.ui.agent_sort`). The server
  // validates the value and rejects unknown modes.
  setAgentSort: (sort: string) =>
    send("POST", "/api/v1/ui/agent-sort", { sort }),
  // Reload config from disk (the app menu's "Reload config").
  reload: () => send("POST", "/api/v1/config/reload", {}),
  // Flips GitHub PR integration and its engine-side sync side effects together, so
  // the Preferences row routes here rather than forking that logic into the generic
  // settings PATCH. Parameterless: the server owns the value, which is safe only
  // because the row is sent only when it changed.
  toggleGithubIntegration: () =>
    send("POST", "/api/v1/ui/toggle-github-integration", {}),
  // The pull request bar's menu item; the server's info status says what the
  // setting now does.
  toggleHideFinishedPullRequests: () =>
    send("POST", "/api/v1/ui/toggle-hide-finished-pull-requests", {}),
  // Asks `gh` again right now: neither a preference nor a config write, but the way
  // back from a failure that has since passed, for someone who cannot restart dux
  // without taking every running agent with it. A changed answer refetches every
  // client's bootstrap document.
  recheckGithub: () => send("POST", "/api/v1/github/recheck", {}),
  // Saves `[server] tailscale` and, when a listener is up, moves the Tailscale
  // listener to match; bespoke because that second half is a live act only the serve
  // loop can perform.
  //
  // The reply is the sentence the server composed, which the TUI shows too, so a
  // second copy written here is how the two drift apart.
  setTailscaleMode: async (
    mode: string,
  ): Promise<{
    mode: string
    warning: boolean
    message: string
    segments?: unknown
  }> => {
    const headers: Record<string, string> = {
      "content-type": "application/json",
    }
    const id = getConnectionId()
    if (id) headers["x-connection-id"] = id
    let resp: Response
    try {
      resp = await apiFetch("/api/v1/server/tailscale-mode", {
        method: "POST",
        credentials: "same-origin",
        headers,
        body: JSON.stringify({ mode }),
        // Above the server's own bound on the change (it runs one bounded
        // address detection), so a slow answer is still an answer.
        signal: AbortSignal.timeout(15_000),
      })
    } catch (e) {
      rethrowAuthInterruption(e)
      throw new Error("Could not reach the server.", { cause: e })
    }
    if (!resp.ok) {
      const detail = (await resp.text().catch(() => "")).trim()
      throw new Error(detail || `request failed (${resp.status})`)
    }
    return resp.json()
  },
  // Persists the instance identity: tab title and favicon colour, either omissible.
  // The server validates the favicon against the curated colour set and caps the title.
  setInstanceIdentity: (body: {
    title?: string
    favicon?: string
  }): Promise<void> =>
    send("POST", "/api/v1/config/instance-identity", body),
  // Persists a patch of the Settings modal's `[ui]`/`[capabilities]`/`[defaults]`
  // fields in one request; every group and leaf is optional and an absent field is
  // left untouched. `title` and `favicon` stay on `setInstanceIdentity`, and
  // `ui.github_integration` keeps its own endpoint.
  //
  // `SettingsBody` in `crates/dux-web/src/config_routes.rs` decides which keys are
  // accepted and is `deny_unknown_fields`, so an invented key is a 400.
  //
  // The leaf type is deliberately an index signature rather than a key union: the
  // caller passes a variable, so excess-property checking never fires and a union
  // here would match everything and reject nothing. Tests on both sides of the wire
  // are what actually pin the key set.
  patchSettings: (patch: {
    ui?: Record<string, SettingValue>
    capabilities?: Record<string, SettingValue>
    defaults?: Record<string, SettingValue>
    // Not a settings field: asks the server to emit no info status for this request.
    // Honored only for a patch confined to the accessory-bar field, so it can never
    // silence another write, and errors still fail loudly.
    quiet?: boolean
  }): Promise<void> => send("PATCH", "/api/v1/config/settings", patch),
  // Read the raw config.toml text for the Monaco editor. Returns the file
  // verbatim (or the plain render of the running config if none exists yet).
  readRawConfig: async (): Promise<RawConfig> => {
    let resp: Response
    try {
      resp = await apiFetch("/api/v1/config/raw", { credentials: "same-origin" })
    } catch (e) {
      rethrowAuthInterruption(e)
      throw new Error("Could not reach the server.", { cause: e })
    }
    if (!resp.ok) {
      const detail = (await resp.text().catch(() => "")).trim()
      throw new Error(detail || `request failed (${resp.status})`)
    }
    const body = (await resp.json()) as { content: string; token: string }
    return { content: body.content, token: body.token }
  },
  // Validate + write the raw config.toml text over the file the editor read
  // (`token` is the read's). A 409 means the file changed since and nothing was
  // written: it throws `ConfigChangedError`. A 400 (invalid TOML, a refused
  // change) throws with the server's message so the editor can show it inline.
  writeRawConfig: async (content: string, token: string): Promise<void> => {
    try {
      await send("PUT", "/api/v1/config/raw", { content, token })
    } catch (e) {
      throw asConfigChanged(e)
    }
  },
}
