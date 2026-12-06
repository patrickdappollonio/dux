// HTTP client for config mutations; stamps `x-connection-id` to route status toasts
// back to this client, and the server emits `config.changed` on success.

import { ReplyError, answerRead } from "./jsonRequest"
import { type Outcome, jsonBodyOr, send, statedMessage, unansweredOutcome } from "./reply"
import type { SettingValue } from "./settingsDescriptors"
import type { MacroView } from "./types"

// Matched verbatim against plain-text save refusals so the editor can style its
// command chip; pinned to the server via `fixed_sentences_cross_language.json`.
export const PASSWORD_EDIT_REFUSAL =
  "The web password cannot be set, changed or removed from the config editor, so nothing was written. Change it from Preferences, which asks for the current password, or with `dux config set server.auth.password` on the machine dux runs on, and keep password_hash as it is in this edit."

function asConfigChanged(outcome: Outcome<unknown>): Error {
  const message = statedMessage(outcome)
  if (outcome.reason === "changed" && outcome.subject === "config-file" && message !== null) {
    return new ConfigChangedError(message)
  }
  return asReplyError(outcome)
}

function asSetChanged(outcome: Outcome<unknown>): Error {
  const message = statedMessage(outcome)
  if (outcome.reason === "changed" && outcome.subject !== "config-file" && message !== null) {
    return new SetChangedError(message)
  }
  return asReplyError(outcome)
}

// A refusal keeps what the reader read, dux's names as chips among it.
function asReplyError(outcome: Outcome<unknown>): Error {
  const status = unansweredOutcome(outcome) ? 0 : outcome.reply.status
  return new ReplyError(outcome.message, status, answerRead(outcome))
}

/** What became of a change dux took: written; still being written, whose end
 * dux tells in its own status; or taken with no record to follow, which
 * `said`, dux's sentence, tells the person. */
export type Taken = { kind: "done" } | { kind: "running" } | { kind: "unrecorded"; said: string }

/** A change dux took whose record already says it failed. dux also ends the
 * record in a status keyed by `operation`, which a page that tells this
 * refusal itself leaves untold. */
export class RecordFailedError extends ReplyError {
  readonly operation: string

  constructor(outcome: Outcome<unknown>, operation: string) {
    super(outcome.message, outcome.reply.status, answerRead(outcome))
    this.name = "RecordFailedError"
    this.operation = operation
  }
}

/** A change dux took and wrote or is writing; any other outcome throws: a
 * record of the write that already failed as `RecordFailedError`, the rest
 * as `toError` builds it. */
function takenChange(outcome: Outcome<unknown>, toError: (failed: Outcome<unknown>) => Error): Taken {
  if (outcome.kind === "done") return { kind: "done" }
  if (outcome.kind === "running") {
    const said = outcome.record === null ? statedMessage(outcome) : null
    return said === null ? { kind: "running" } : { kind: "unrecorded", said }
  }
  if (outcome.kind === "failed" && outcome.record !== null) {
    throw new RecordFailedError(outcome, outcome.record.id)
  }
  throw toError(outcome)
}

// The client's deadline keeps a hung server from wedging dialogs that disable
// their form while pending.
const CHANGE_DEADLINE_MS = 15_000

function request(method: string, path: string, body: unknown): Promise<Outcome<unknown>> {
  return send(method, path, {
    change: true,
    json: body,
    connection: true,
    timeoutMs: CHANGE_DEADLINE_MS,
  })
}

async function sendChange(method: string, path: string, body: unknown): Promise<Taken> {
  return takenChange(await request(method, path, body), asReplyError)
}

async function sendSet(method: string, path: string, body: unknown): Promise<Taken> {
  return takenChange(await request(method, path, body), asSetChanged)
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
  // bootstrap's `macros_version`) throws `SetChangedError`.
  updateMacros: (entries: MacroView[], version?: string) =>
    sendSet("PUT", "/api/v1/macros", { entries, version }),
  // Persist the workspace-wide env map (replace-wholesale), with the same
  // `version` rule against `global_env_version`.
  persistGlobalEnv: (env: Record<string, string>, version?: string) =>
    sendSet("PUT", "/api/v1/global-env", { env, version }),
  setChangesPaneVisible: (visible: boolean) =>
    sendChange("PUT", "/api/v1/ui/changes-pane", { visible }),
  setAgentSort: (sort: string) =>
    sendChange("POST", "/api/v1/ui/agent-sort", { sort }),
  reload: () => sendChange("POST", "/api/v1/config/reload", {}),
  // Separate from settings PATCH because flipping triggers engine-side PR sync.
  // Parameterless toggle: callers invoke it only when the value actually changed.
  toggleGithubIntegration: () =>
    sendChange("POST", "/api/v1/ui/toggle-github-integration", {}),
  toggleHideFinishedPullRequests: () =>
    sendChange("POST", "/api/v1/ui/toggle-hide-finished-pull-requests", {}),
  // Re-probes `gh` immediately; a changed result triggers a bootstrap refetch on all clients.
  recheckGithub: () => sendChange("POST", "/api/v1/github/recheck", {}),
  // Saves `[server] tailscale` and live-reconfigures the Tailscale listener;
  // returns the server-composed status sentence shared with the TUI. A mode
  // saved that the listener could not follow is saved, with dux's sentence as
  // a warning.
  setTailscaleMode: async (
    mode: string,
  ): Promise<{
    mode: string
    warning: boolean
    message: string
    segments?: unknown
  }> => {
    // The change's deadline is above the server's own bound on it (it runs one
    // bounded address detection), so a slow answer is still an answer.
    const outcome = await request("POST", "/api/v1/server/tailscale-mode", { mode })
    if (outcome.kind === "partly-done") {
      const segments = typeof outcome.prose === "string" ? undefined : outcome.prose
      return { mode, warning: true, message: outcome.message, segments }
    }
    return jsonBodyOr(outcome, asReplyError) as {
      mode: string
      warning: boolean
      message: string
      segments?: unknown
    }
  },
  setInstanceIdentity: (body: {
    title?: string
    favicon?: string
  }): Promise<Taken> =>
    sendChange("POST", "/api/v1/config/instance-identity", body),
  // Server `SettingsBody` (`config_routes.rs`) uses `deny_unknown_fields`; leaves
  // stay `Record` because variable patches skip excess-property checks (tests pin keys).
  patchSettings: (patch: {
    ui?: Record<string, SettingValue>
    capabilities?: Record<string, SettingValue>
    defaults?: Record<string, SettingValue>
    // Suppresses the server's info status toast; honored only for patches confined
    // to the accessory-bar field (errors still surface).
    quiet?: boolean
  }): Promise<Taken> => sendChange("PATCH", "/api/v1/config/settings", patch),
  // Returns raw `config.toml`, or the rendered running config if no file exists yet.
  readRawConfig: async (): Promise<RawConfig> => {
    const outcome = await send("GET", "/api/v1/config/raw", { change: false })
    const body = jsonBodyOr(outcome, asReplyError) as { content: string; token: string }
    return { content: body.content, token: body.token }
  },
  // Validates and writes `config.toml` against `token`; throws `ConfigChangedError`
  // when the file changed since it was read.
  writeRawConfig: async (content: string, token: string): Promise<void> => {
    takenChange(await request("PUT", "/api/v1/config/raw", { content, token }), asConfigChanged)
  },
}
