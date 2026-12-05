// Uploads one dropped file per request (raw body, filename query param). The server
// only saves; the caller pastes the returned path over its own gated PTY socket.

import { apiFetch, rethrowAuthInterruption } from "./apiFetch"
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

export class FileDropApiError extends Error {
  readonly status: number
  constructor(message: string, status: number) {
    super(message)
    this.name = "FileDropApiError"
    this.status = status
  }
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
    if (refusal !== null) throw new FileDropApiError(refusal, ROW_DRIVEN_STATUS)
  }
  const params = new URLSearchParams({ pty: opts.pty, filename: file.name })
  const conn = opts.conn?.() ?? null
  if (conn) params.set("conn", conn)
  if (opts.dir !== undefined) params.set("dir", opts.dir)
  let resp: Response
  try {
    resp = await apiFetch(`/api/v1/file-drop?${params.toString()}`, {
      method: "POST",
      credentials: "same-origin",
      headers: { "content-type": "application/octet-stream" },
      body: file,
    })
  } catch (e) {
    rethrowAuthInterruption(e)
    throw new FileDropApiError("could not reach the server", 0)
  }
  if (!resp.ok) {
    const detail = (await resp.text().catch(() => "")).trim()
    throw new FileDropApiError(
      detail || `the server refused the upload (${resp.status})`,
      resp.status,
    )
  }
  return (await resp.json()) as SavedDropResponse
}
