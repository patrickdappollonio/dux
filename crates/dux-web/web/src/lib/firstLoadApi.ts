// Dismissal writes the server's shared `last_seen_version` (also read by the TUI), not localStorage.
// Each request stamps the connection id so the server routes status back to this client.

import { apiFetch, rethrowAuthInterruption } from "./apiFetch"
import { getConnectionId } from "./connection"
import type { ReleaseNotesView } from "./bootstrapApi"

function headers(): Record<string, string> {
  const h: Record<string, string> = { "content-type": "application/json" }
  const id = getConnectionId()
  if (id) h["x-connection-id"] = id
  return h
}

/** Thrown by `fetchReleaseNotes` so the caller can toast the server's reason. `status` is the
 * HTTP status, 0 for a transport failure; a 404 (no release for this tag) cannot be retried. */
export class ReleaseNotesFetchError extends Error {
  readonly status: number

  constructor(message: string, status: number) {
    super(message)
    this.name = "ReleaseNotesFetchError"
    this.status = status
  }
}

export const firstLoadApi = {
  // Records the running version as seen; called for automatic screens, not on-demand app-menu opens.
  dismiss: async (): Promise<void> => {
    let resp: Response
    try {
      resp = await apiFetch("/api/v1/first-load/dismiss", {
        method: "POST",
        credentials: "same-origin",
        headers: headers(),
        body: "{}",
      })
    } catch (e) {
      rethrowAuthInterruption(e)
      throw new Error("Could not reach the server.", { cause: e })
    }
    if (!resp.ok) {
      const detail = (await resp.text().catch(() => "")).trim()
      throw new Error(detail || `request failed (${resp.status})`)
    }
  },

  // May wait on a cached GitHub fetch, so callers show a loading state.
  // `ui.disable_release_notes` suppresses only the automatic screen, not this endpoint.
  fetchReleaseNotes: async (): Promise<ReleaseNotesView> => {
    let resp: Response
    try {
      resp = await apiFetch("/api/v1/release-notes", {
        credentials: "same-origin",
        headers: headers(),
      })
    } catch (e) {
      rethrowAuthInterruption(e)
      throw new ReleaseNotesFetchError("Could not reach the server.", 0)
    }
    if (!resp.ok) {
      const detail = (await resp.text().catch(() => "")).trim()
      throw new ReleaseNotesFetchError(
        detail || `request failed (${resp.status})`,
        resp.status,
      )
    }
    return (await resp.json()) as ReleaseNotesView
  },
}
