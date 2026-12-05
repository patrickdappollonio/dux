// HTTP client for config mutations; stamps `x-connection-id` to route status toasts
// back to this client, and the server emits `config.changed` on success.

import { apiFetch, rethrowAuthInterruption } from "./apiFetch"
import { getConnectionId } from "./connection"
import type { SettingValue } from "./settingsDescriptors"
import type { MacroView } from "./types"

// Matched verbatim against plain-text save refusals so the editor can style its
// command chip; pinned to the server via `fixed_sentences_cross_language.json`.
export const PASSWORD_EDIT_REFUSAL =
  "The web password cannot be set, changed or removed from the config editor, so nothing was written. Change it from Preferences, which asks for the current password, or with `dux config set server.auth.password` on the machine dux runs on, and keep password_hash as it is in this edit."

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
      // Prevents a hung server from wedging dialogs that disable their form while pending.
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

// Raw `config.toml` changed on disk since the editor read it; the server wrote
// nothing and `message` is its sentence.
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
  setChangesPaneVisible: (visible: boolean) =>
    send("PUT", "/api/v1/ui/changes-pane", { visible }),
  setAgentSort: (sort: string) =>
    send("POST", "/api/v1/ui/agent-sort", { sort }),
  reload: () => send("POST", "/api/v1/config/reload", {}),
  // Separate from settings PATCH because flipping triggers engine-side PR sync.
  // Parameterless toggle: callers invoke it only when the value actually changed.
  toggleGithubIntegration: () =>
    send("POST", "/api/v1/ui/toggle-github-integration", {}),
  toggleHideFinishedPullRequests: () =>
    send("POST", "/api/v1/ui/toggle-hide-finished-pull-requests", {}),
  // Re-probes `gh` immediately; a changed result triggers a bootstrap refetch on all clients.
  recheckGithub: () => send("POST", "/api/v1/github/recheck", {}),
  // Saves `[server] tailscale` and live-reconfigures the Tailscale listener;
  // returns the server-composed status sentence shared with the TUI.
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
  setInstanceIdentity: (body: {
    title?: string
    favicon?: string
  }): Promise<void> =>
    send("POST", "/api/v1/config/instance-identity", body),
  // Server `SettingsBody` (`config_routes.rs`) uses `deny_unknown_fields`; leaves
  // stay `Record` because variable patches skip excess-property checks (tests pin keys).
  patchSettings: (patch: {
    ui?: Record<string, SettingValue>
    capabilities?: Record<string, SettingValue>
    defaults?: Record<string, SettingValue>
    // Suppresses the server's info status toast; honored only for patches confined
    // to the accessory-bar field (errors still surface).
    quiet?: boolean
  }): Promise<void> => send("PATCH", "/api/v1/config/settings", patch),
  // Returns raw `config.toml`, or the rendered running config if no file exists yet.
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
  // Validates and writes `config.toml` against `token`; throws `ConfigChangedError` on 409.
  writeRawConfig: async (content: string, token: string): Promise<void> => {
    try {
      await send("PUT", "/api/v1/config/raw", { content, token })
    } catch (e) {
      throw asConfigChanged(e)
    }
  },
}
