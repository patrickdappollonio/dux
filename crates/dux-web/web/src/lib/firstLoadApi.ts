// Dismissal writes the server's shared `last_seen_version` (also read by the TUI), not localStorage.
// Each request stamps the connection id so the server routes status back to this client.

import type { ReleaseNotesView } from "./bootstrapApi"
import { bodyOr, jsonBodyOr, plainError, send } from "./reply"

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
    const outcome = await send("POST", "/api/v1/first-load/dismiss", {
      change: true,
      json: {},
      connection: true,
    })
    bodyOr(outcome, plainError)
  },

  // May wait on a cached GitHub fetch, so callers show a loading state.
  // `ui.disable_release_notes` suppresses only the automatic screen, not this endpoint.
  fetchReleaseNotes: async (): Promise<ReleaseNotesView> => {
    const outcome = await send<ReleaseNotesView>("GET", "/api/v1/release-notes", {
      change: false,
      headers: { "content-type": "application/json" },
      connection: true,
    })
    return jsonBodyOr(
      outcome,
      (failed) => new ReleaseNotesFetchError(failed.message, failed.reply.status),
    )
  },
}
