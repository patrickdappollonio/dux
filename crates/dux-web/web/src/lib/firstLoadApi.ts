// Dismissal writes the server's shared `last_seen_version` (also read by the TUI), not localStorage.
// Each request stamps the connection id so the server routes status back to this client.

import type { ReleaseNotesView } from "./bootstrapApi"
import { type AnswerRead, ReplyError, answerRead, replyErrorAs } from "./jsonRequest"
import { bodyOr, jsonBodyOr, plainError, send } from "./reply"

/** Thrown by `fetchReleaseNotes` with the reader's kind, reason, subject and prose:
 * `unknown` with subject `release-notes` cannot be retried; `no-answer` may be tried again. */
export class ReleaseNotesFetchError extends ReplyError {
  constructor(message: string, status: number, read: AnswerRead = answerRead(null)) {
    super(message, status, read)
    this.name = "ReleaseNotesFetchError"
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
      replyErrorAs((message, status, read) => new ReleaseNotesFetchError(message, status, read)),
    )
  },
}
