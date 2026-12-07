// Uploads one dropped file per request (raw body, filename query param). The server
// only saves; the caller pastes the returned path over its own gated PTY socket.

import { type AnswerRead, ReplyError, answerRead } from "./jsonRequest"
import { type Reason, type Unanswered, jsonBodyOr, send, unansweredOutcome } from "./reply"
import { ROW_DRIVEN_STATUS } from "./rowDriven"
import { takeoverRefusalForRow } from "./takeoverFlight"

export interface SavedDropResponse {
  path: string
  saved_name: string
  requested_name: string
  folder: string
  folder_label: string
  renamed: boolean
}

export class FileDropApiError extends ReplyError {
  constructor(
    message: string,
    status: number,
    reason: Reason | Unanswered | null,
    read?: AnswerRead,
  ) {
    super(
      message,
      status,
      read ?? { ...answerRead(null), reason, said: message === "" ? null : message },
    )
    this.name = "FileDropApiError"
  }
}

/** True when dux refused this one file for something about the file itself.
 * Every other refusal (the drop off, an unknown terminal, another device
 * driving the row) would answer the rest of the batch the same way. */
export function isPerFileDropRefusal(error: unknown): boolean {
  return (
    error instanceof FileDropApiError &&
    (error.reason === "too-large" || error.field === "filename")
  )
}

// `dir !== undefined` targets the editor tree (`""` = root) instead of a pane. `conn`
// is read after any in-flight takeover settles and sent via query (header is events-only).
export async function uploadDroppedFile(
  file: File,
  opts: { pty: string; row: string; conn: (() => string | null) | null; dir?: string },
): Promise<SavedDropResponse> {
  const held = takeoverRefusalForRow(opts.row)
  if (held !== null) {
    const refusal = await held
    if (refusal !== null) {
      throw new FileDropApiError(refusal, ROW_DRIVEN_STATUS, "driven", {
        ...answerRead(null),
        kind: "driven",
        reason: "driven",
        said: refusal,
      })
    }
  }
  const params = new URLSearchParams({ pty: opts.pty, filename: file.name })
  const conn = opts.conn?.() ?? null
  if (conn) params.set("conn", conn)
  if (opts.dir !== undefined) params.set("dir", opts.dir)
  const outcome = await send<SavedDropResponse>("POST", `/api/v1/file-drop?${params.toString()}`, {
    change: true,
    raw: file,
    headers: { "content-type": "application/octet-stream" },
  })
  return jsonBodyOr(outcome, (failed) => {
    const read = answerRead(failed)
    if (unansweredOutcome(failed)) {
      return new FileDropApiError("could not reach the server", 0, failed.reason, read)
    }
    const { status, text } = failed.reply
    const message = text === "" ? `the server refused the upload (${String(status)})` : failed.message
    return new FileDropApiError(message, status, failed.reason, read)
  })
}
