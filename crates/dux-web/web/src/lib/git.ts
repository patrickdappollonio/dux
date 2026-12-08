// HTTP client for per-session git mutations; changed-files updates still arrive over the socket.
// The server validates session and path containment; project-scoped operations live in `projectsApi`.

import { type AnswerRead, ReplyError, answerRead, refusedReplyError } from "./jsonRequest"
import type { Prose } from "./prose"
import { type Accepted, type Outcome, acceptedOr, bodyOr, jsonBodyOr, send } from "./reply"
import { isRowDriven } from "./rowDriven"

export class GitRequestError extends ReplyError {
  constructor(message: string, status: number, read: AnswerRead) {
    super(message, status, read)
    this.name = "GitRequestError"
  }
}

function refusal(outcome: Outcome<unknown>): Error {
  return new GitRequestError(
    lostSentence(outcome) ?? outcome.message,
    outcome.reply.status,
    answerRead(outcome),
  )
}

/** What a request the network dropped before dux answered came to, or null. */
function lostSentence(outcome: Outcome<unknown>): string | null {
  if (outcome.kind !== "no-answer" || outcome.reason !== "network") return null
  return outcome.changed === "unknown"
    ? "The connection to dux dropped before it answered, so it is not known whether the change was made. Look at the changes before trying again."
    : "The connection to dux dropped before it answered. Try again once dux is reachable."
}

async function postGit(
  path: string,
  body: Record<string, unknown>,
  opts?: { change?: boolean },
): Promise<void> {
  const outcome = await send("POST", path, { change: opts?.change ?? true, json: body })
  bodyOr(outcome, refusal)
}

/** Sends a push or a pull, which dux answers with the record whose end its
 * status tells; one whose record had already failed throws `RecordFailedError`. */
async function sendBranchAction(path: string): Promise<Accepted> {
  // Scopes dux's status for the record to this client; absent until the `connected` frame.
  const outcome = await send("POST", path, { change: true, json: {}, connection: true })
  return acceptedOr(outcome, (failed) => refusedReplyError(failed, refusal))
}

// Nested repos and worktrees skipped during folder staging so git does not record gitlinks.
export interface LeftOut {
  left_out_repositories?: number
  left_out_worktrees?: number
}

// User confirmation for a discard: `kind` is "file" or a folder row kind;
// "directory" carries `files`, the dialog's count that the server refuses to exceed.
export interface DiscardConfirmation {
  kind: string
  files?: number
}

// Batch stage/unstage result; `said` carries dux's own chips sentence on a partial batch.
export interface BatchResult extends LeftOut {
  done: string[]
  refused: string[]
  reasons?: Record<string, string>
  said?: string | Prose
}

function isStringArray(value: unknown): value is string[] {
  return Array.isArray(value) && value.every((item) => typeof item === "string")
}

function isStringRecord(value: unknown): value is Record<string, string> {
  if (typeof value !== "object" || value === null || Array.isArray(value)) return false
  return Object.values(value).every((item) => typeof item === "string")
}

function readBatchResult(body: unknown): BatchResult | null {
  if (typeof body !== "object" || body === null) return null
  const record = body as Record<string, unknown>
  if (!isStringArray(record.done) || !isStringArray(record.refused)) return null
  return {
    done: record.done,
    refused: record.refused,
    ...(isStringRecord(record.reasons) ? { reasons: record.reasons } : {}),
    ...(typeof record.left_out_repositories === "number"
      ? { left_out_repositories: record.left_out_repositories }
      : {}),
    ...(typeof record.left_out_worktrees === "number"
      ? { left_out_worktrees: record.left_out_worktrees }
      : {}),
  }
}

async function postGitJson<T>(
  path: string,
  body: Record<string, unknown>,
): Promise<T> {
  const outcome = await send<T>("POST", path, { change: true, json: body })
  return jsonBodyOr(outcome, refusal)
}

/** Sends a bulk stage or unstage: accepts both an all-done reply and a partly-done
 * refusal carrying `x-dux-done: paths` with the done and refused lists. */
async function postBatchGit(
  path: string,
  body: Record<string, unknown>,
): Promise<BatchResult> {
  const outcome = await send<BatchResult>("POST", path, { change: true, json: body })
  if (outcome.taken) return jsonBodyOr(outcome, refusal)
  if (outcome.kind === "partly-done" && outcome.stopped?.done.includes("paths")) {
    const partial = readBatchResult(outcome.body)
    if (partial !== null) {
      const said = answerRead(outcome).said
      return said !== null ? { ...partial, said } : partial
    }
  }
  throw refusal(outcome)
}

const gitUrl = (sessionId: string, action: string) =>
  `/api/v1/sessions/${encodeURIComponent(sessionId)}/git/${action}`

const plainDiscardUrl = (sessionId: string) =>
  `/api/v1/sessions/${encodeURIComponent(sessionId)}/changes/discard`

export interface DiscardManyFailure {
  path: string
  message: string
  said?: Prose
  retryable?: boolean
  changedFile?: boolean
}

export interface DiscardManyStopped {
  message: string
  said?: Prose
  unsent: number
}

function discardStoppedFrom(err: Error, unsent: number): DiscardManyStopped {
  return {
    message: err.message,
    ...(err instanceof ReplyError && Array.isArray(err.said) ? { said: err.said } : {}),
    unsent,
  }
}

function discardFailureFrom(path: string, err: unknown): DiscardManyFailure {
  const retryable =
    err instanceof ReplyError && err.reason === "in-the-way" && err.retryAfter !== null
  const changedFile =
    err instanceof ReplyError && err.reason === "changed" && err.subject === "file"
  return {
    path,
    message: err instanceof Error ? err.message : "discard failed",
    ...(err instanceof ReplyError && Array.isArray(err.said) ? { said: err.said } : {}),
    ...(retryable ? { retryable: true } : {}),
    ...(changedFile ? { changedFile: true } : {}),
  }
}

export const git = {
  stage: (sessionId: string, path: string) =>
    postGitJson<LeftOut>(gitUrl(sessionId, "stage"), { path }),
  unstage: (sessionId: string, path: string) =>
    postGit(gitUrl(sessionId, "unstage"), { path }),
  // Stages all paths in one git call and one changed-files broadcast.
  stageMany: (sessionId: string, paths: string[]) =>
    postBatchGit(gitUrl(sessionId, "stage-files"), { paths }),
  unstageMany: (sessionId: string, paths: string[]) =>
    postBatchGit(gitUrl(sessionId, "unstage-files"), { paths }),
  // Sequential per-file requests because parallel git checkouts contend on index.lock and
  // one refusal should not block the rest; stops early only on a row-driven refusal.
  discardMany: async (
    sessionId: string,
    paths: string[],
    confirmations: Readonly<Record<string, DiscardConfirmation>>,
  ): Promise<{
    done: string[]
    // Server-reported deleted file count per completed path.
    deleted: Record<string, number>
    failed: DiscardManyFailure[]
    stopped?: DiscardManyStopped
  }> => {
    const done: string[] = []
    const deleted: Record<string, number> = {}
    const failed: DiscardManyFailure[] = []
    for (const [index, path] of paths.entries()) {
      try {
        const answer = await postGitJson<{ files_deleted?: number } | undefined>(
          gitUrl(sessionId, "discard"),
          { path, ...(confirmations[path] ?? { kind: "file" }) },
        )
        done.push(path)
        if (typeof answer?.files_deleted === "number") deleted[path] = answer.files_deleted
      } catch (err) {
        if (isRowDriven(err)) {
          return {
            done,
            deleted,
            failed,
            stopped: discardStoppedFrom(err, paths.length - index),
          }
        }
        failed.push(discardFailureFrom(path, err))
      }
    }
    return { done, deleted, failed }
  },
  // Deliberately omits `untracked`: the server derives delete vs. restore from live git status.
  // Returns the server's deleted file count when reported.
  discard: async (
    sessionId: string,
    path: string,
    confirmation: DiscardConfirmation,
  ): Promise<number | undefined> => {
    // A discard dux took to run on answers without a body.
    const answer = await postGitJson<{ files_deleted?: number } | undefined>(
      gitUrl(sessionId, "discard"),
      { path, ...confirmation },
    )
    return answer?.files_deleted
  },
  // Permanently deletes a file or folder in a dux-created standalone folder without git.
  discardPlain: (sessionId: string, path: string) =>
    postGit(plainDiscardUrl(sessionId), { path }),
  // Sequential deletes for ticked plain-folder entries; stops early only on a row-driven refusal.
  discardPlainMany: async (
    sessionId: string,
    paths: string[],
  ): Promise<{
    done: string[]
    failed: DiscardManyFailure[]
    stopped?: DiscardManyStopped
  }> => {
    const done: string[] = []
    const failed: DiscardManyFailure[] = []
    for (const [index, path] of paths.entries()) {
      try {
        await postGit(plainDiscardUrl(sessionId), { path })
        done.push(path)
      } catch (err) {
        if (isRowDriven(err)) {
          return {
            done,
            failed,
            stopped: discardStoppedFrom(err, paths.length - index),
          }
        }
        failed.push(discardFailureFrom(path, err))
      }
    }
    return { done, failed }
  },
  commit: (sessionId: string, message: string) =>
    postGit(gitUrl(sessionId, "commit"), { message }),
  // Triggers an immediate changed-files recompute without mutating git state.
  refreshChanges: (sessionId: string) =>
    postGit(gitUrl(sessionId, "refresh-changes"), {}, { change: false }),
  push: (sessionId: string) => sendBranchAction(gitUrl(sessionId, "push")),
  pull: (sessionId: string) => sendBranchAction(gitUrl(sessionId, "pull")),
}
