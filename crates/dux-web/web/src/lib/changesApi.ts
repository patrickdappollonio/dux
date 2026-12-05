// HTTP client for session changed-files and folded-folder children with request deadlines.

import { apiFetch, rethrowAuthInterruption } from "./apiFetch"
import { changesRequestTimeoutMs } from "./connectionTiming"
import type { ChangedFileView } from "./types"

export interface SessionChangesResponse {
  rev: number
  staged: ChangedFileView[]
  unstaged: ChangedFileView[]
}

/** Failed changes fetch; `status` is 0 on transport/timeout failures (404 means session gone). */
export class ChangesFetchError extends Error {
  readonly status: number
  /** Advisory `Retry-After` (seconds) from a 409 git-lock/rebase response, or null. */
  readonly retryAfter: number | null

  constructor(message: string, status: number, retryAfter: number | null = null) {
    super(message)
    this.name = "ChangesFetchError"
    this.status = status
    this.retryAfter = retryAfter
  }
}

function parseRetryAfter(raw: string | null): number | null {
  if (!raw) return null
  const seconds = Number(raw)
  return Number.isFinite(seconds) && seconds >= 0 ? seconds : null
}

/** Raised when a caller's AbortSignal supersedes the request (suppressed from UI errors). */
export class ChangesFetchAborted extends Error {
  constructor() {
    super("The changed-files request was superseded.")
    this.name = "ChangesFetchAborted"
  }
}

/** Fetches a session's changed files; caller abort rejects with `ChangesFetchAborted`,
 *  while `changes_request_timeout_seconds` expiry rejects with `ChangesFetchError` (status 0). */
export async function fetchChanges(
  sessionId: string,
  signal?: AbortSignal,
): Promise<SessionChangesResponse> {
  return fetchJsonWithDeadline<SessionChangesResponse>(
    `/api/v1/sessions/${encodeURIComponent(sessionId)}/changes`,
    signal,
    (seconds) =>
      `The server did not send this session's changed files within ${seconds} seconds. The connection may have stalled; Refresh to try again.`,
    "Could not read the changed files.",
  )
}

export interface FolderChildrenResponse {
  dir: string
  side: "staged" | "unstaged"
  children: ChangedFileView[]
}

/** Fetches one level of a folded folder under the same abort and deadline rules as `fetchChanges`. */
export async function fetchFolderChildren(
  sessionId: string,
  dir: string,
  side: "staged" | "unstaged",
  signal?: AbortSignal,
): Promise<FolderChildrenResponse> {
  const query = new URLSearchParams({ dir, side })
  return fetchJsonWithDeadline<FolderChildrenResponse>(
    `/api/v1/sessions/${encodeURIComponent(sessionId)}/changes/children?${query}`,
    signal,
    (seconds) =>
      `The server did not list what is inside ${dir}/ within ${seconds} seconds. The connection may have stalled; Retry to try again.`,
    "Could not read the folder's contents.",
  )
}

async function fetchJsonWithDeadline<T>(
  url: string,
  signal: AbortSignal | undefined,
  timeoutMessage: (seconds: number) => string,
  unreadable: string,
): Promise<T> {
  const controller = new AbortController()
  const deadlineMs = changesRequestTimeoutMs()
  let timedOut = false
  const timer = setTimeout(() => {
    timedOut = true
    controller.abort()
  }, deadlineMs)
  const forward = () => controller.abort()
  if (signal?.aborted) controller.abort()
  else signal?.addEventListener("abort", forward)
  const stopped = (fallback: ChangesFetchError): Error => {
    if (timedOut) return new ChangesFetchError(timeoutMessage(deadlineMs / 1000), 0)
    if (controller.signal.aborted) return new ChangesFetchAborted()
    return fallback
  }
  try {
    let resp: Response
    try {
      resp = await apiFetch(url, { credentials: "same-origin", signal: controller.signal })
    } catch (e) {
      rethrowAuthInterruption(e)
      // Status 0 marks transport failures retryable rather than a 404 "session gone".
      throw stopped(new ChangesFetchError("Could not reach the server.", 0))
    }
    if (!resp.ok) {
      const detail = (await resp.text().catch(() => "")).trim()
      throw stopped(
        new ChangesFetchError(
          detail || `request failed (${resp.status})`,
          resp.status,
          parseRetryAfter(resp.headers.get("retry-after")),
        ),
      )
    }
    try {
      return (await resp.json()) as T
    } catch (error) {
      throw stopped(
        new ChangesFetchError(error instanceof Error ? error.message : unreadable, 0),
      )
    }
  } finally {
    clearTimeout(timer)
    signal?.removeEventListener("abort", forward)
  }
}
