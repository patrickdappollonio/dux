// HTTP client for reading and saving the running provider configuration
// (`GET /api/v1/providers` and `PUT /api/v1/providers`).

import { apiFetch, rethrowAuthInterruption } from "./apiFetch"
import { SetChangedError } from "./configApi"
import { getConnectionId } from "./connection"
import type { ProseSegment } from "./prose"

export { SetChangedError }

export type WebDragDropPaste = "bare" | "single_quoted" | "double_quoted" | "backslash_escaped"

export interface ProviderSettings {
  command: string
  args: string[]
  resume_args: string[]
  resume_wait_timeout_ms: number
  install_hint: string | null
  forward_scroll: boolean | null
  web_dragdrop_paste: WebDragDropPaste
}

export interface ProviderProjectUse {
  id: string
  name: string
}

export interface ProviderAgentUse {
  id: string
  name: string
  running: boolean
}

export interface ProviderTabUse {
  id: string
  session_id: string
  agent_name: string
  running: boolean
}

export interface ProviderUsage {
  is_default: boolean
  projects: ProviderProjectUse[]
  agents: ProviderAgentUse[]
  tabs: ProviderTabUse[]
}

export interface ProviderEntry {
  name: string
  built_in: boolean
  settings: ProviderSettings
  shipped: ProviderSettings | null
  usage: ProviderUsage
}

export interface ProvidersSnapshot {
  default_provider: string
  version: string
  providers: ProviderEntry[]
}

export interface SaveProviderEntry {
  name: string
  renamed_from?: string | null
  /** Added in this save: it never continues a saved provider of the same name. */
  is_new?: boolean
  settings: ProviderSettings
}

export interface SaveProvidersRequest {
  providers: SaveProviderEntry[]
  default_provider?: string
  version?: string
  forceConnected?: boolean
}

export interface SaveProvidersResult {
  version?: string
  default_provider?: string
  message: string
  segments?: ProseSegment[]
}

function statusError(message: string, status: number): Error & { status: number } {
  const err = new Error(message) as Error & { status: number }
  err.status = status
  return err
}

// A refusal because another device drives an agent the save would change: its
// sentence and, when the server sent them, its parts with the names marked.
function parseDriven(detail: string): Error & { status: number; segments?: unknown } {
  try {
    const parsed = JSON.parse(detail) as { message?: unknown; segments?: unknown }
    if (typeof parsed.message === "string") {
      const err = statusError(parsed.message, 423) as Error & {
        status: number
        segments?: unknown
      }
      err.segments = parsed.segments
      return err
    }
  } catch {
    // Plain-text refusal.
  }
  return statusError(detail || "request failed (423)", 423)
}

function parseSetChanged(detail: string): SetChangedError | null {
  try {
    const parsed = JSON.parse(detail) as { error?: unknown; message?: unknown }
    if (parsed.error === "changed" && typeof parsed.message === "string") {
      return new SetChangedError(parsed.message)
    }
  } catch {
    // Plain-text refusal.
  }
  return null
}

export const providersApi = {
  read: async (): Promise<ProvidersSnapshot> => {
    let resp: Response
    try {
      resp = await apiFetch("/api/v1/providers", {
        credentials: "same-origin",
        signal: AbortSignal.timeout(15_000),
      })
    } catch (e) {
      rethrowAuthInterruption(e)
      throw new Error("Could not reach the server.", { cause: e })
    }
    if (!resp.ok) {
      const detail = (await resp.text().catch(() => "")).trim()
      throw statusError(detail || `request failed (${resp.status})`, resp.status)
    }
    return (await resp.json()) as ProvidersSnapshot
  },

  save: async (request: SaveProvidersRequest): Promise<SaveProvidersResult> => {
    const { forceConnected, ...body } = request
    const path = forceConnected
      ? "/api/v1/providers?force_connected=true"
      : "/api/v1/providers"
    const headers: Record<string, string> = { "content-type": "application/json" }
    const id = getConnectionId()
    if (id) headers["x-connection-id"] = id

    let resp: Response
    try {
      resp = await apiFetch(path, {
        method: "PUT",
        credentials: "same-origin",
        headers,
        body: JSON.stringify(body),
        signal: AbortSignal.timeout(15_000),
      })
    } catch (e) {
      rethrowAuthInterruption(e)
      throw new Error("Could not reach the server.", { cause: e })
    }
    const text = (await resp.text().catch(() => "")).trim()
    if (!resp.ok) {
      if (resp.status === 409) {
        const changed = parseSetChanged(text)
        if (changed) throw changed
      }
      if (resp.status === 423) throw parseDriven(text)
      throw statusError(text || `request failed (${resp.status})`, resp.status)
    }
    try {
      const parsed = JSON.parse(text) as SaveProvidersResult
      return {
        version: typeof parsed.version === "string" ? parsed.version : undefined,
        default_provider:
          typeof parsed.default_provider === "string" ? parsed.default_provider : undefined,
        message: typeof parsed.message === "string" ? parsed.message : "Saved provider settings.",
        segments: Array.isArray(parsed.segments) ? parsed.segments : undefined,
      }
    } catch {
      return { message: "Saved provider settings." }
    }
  },
}
