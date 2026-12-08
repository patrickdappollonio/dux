// HTTP client for session changed-files and folded-folder children with request deadlines.

import { changesRequestTimeoutMs } from "./connectionTiming"
import { type AnswerRead, ReplyError, answerRead } from "./jsonRequest"
import { bodyOr, send } from "./reply"
import type { ChangedFileView } from "./types"

export interface SessionChangesResponse {
  rev: number
  staged: ChangedFileView[]
  unstaged: ChangedFileView[]
}

/** Failed changes fetch carrying the reader's classification and chips (`status` is 0 on transport/timeout failures). */
export class ChangesFetchError extends ReplyError {
  constructor(
    message: string,
    status: number,
    retryAfter: number | null = null,
    read: AnswerRead = answerRead(null),
  ) {
    super(message, status, { ...read, retryAfter: retryAfter ?? read.retryAfter ?? null })
    this.name = "ChangesFetchError"
  }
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
  const deadlineMs = changesRequestTimeoutMs()
  const outcome = await send<T>("GET", url, {
    change: false,
    signal,
    timeoutMs: deadlineMs,
  })
  if (outcome.kind === "no-answer" && outcome.reason === "timeout") {
    throw new ChangesFetchError(timeoutMessage(deadlineMs / 1000), 0, null, answerRead(outcome))
  }
  if (outcome.kind === "no-answer" && outcome.reason === "aborted") {
    throw new ChangesFetchAborted()
  }
  const body = bodyOr(
    outcome,
    (failed) =>
      new ChangesFetchError(
        failed.message,
        failed.reply.status,
        failed.retryAfter,
        answerRead(failed),
      ),
  )
  const { bodyError } = outcome.reply
  if (bodyError !== null) {
    throw new ChangesFetchError(
      bodyError instanceof Error ? bodyError.message : unreadable,
      0,
      null,
      answerRead(null),
    )
  }
  return body
}
