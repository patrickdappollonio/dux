// HTTP client for per-session git mutations; changed-files updates still arrive over the socket.
// The server validates session and path containment; project-scoped operations live in `projectsApi`.

import { apiFetch } from "./apiFetch"
import { getConnectionId } from "./connection"
import { isRowDriven } from "./rowDriven"

export class GitRequestError extends Error {
  readonly status: number
  constructor(message: string, status: number) {
    super(message)
    this.name = "GitRequestError"
    this.status = status
  }
}

async function refusal(resp: Response): Promise<GitRequestError> {
  const detail = (await resp.text().catch(() => "")).trim()
  return new GitRequestError(detail || `request failed (${resp.status})`, resp.status)
}

async function postGit(
  path: string,
  body: Record<string, unknown>,
  opts?: { scopeToConnection?: boolean },
): Promise<void> {
  const headers: Record<string, string> = {
    "content-type": "application/json",
  }
  // Scopes async status-stream toasts to this client; absent until the `connected` frame.
  if (opts?.scopeToConnection) {
    const id = getConnectionId()
    if (id) headers["x-connection-id"] = id
  }
  const resp = await apiFetch(path, {
    method: "POST",
    credentials: "same-origin",
    headers,
    body: JSON.stringify(body),
  })
  if (!resp.ok) throw await refusal(resp)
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

// Batch stage/unstage result; `reasons` holds server explanations for per-path refusals,
// while other refused paths had already left the target section.
export interface BatchResult extends LeftOut {
  done: string[]
  refused: string[]
  reasons?: Record<string, string>
}

async function postGitJson<T>(
  path: string,
  body: Record<string, unknown>,
): Promise<T> {
  const resp = await apiFetch(path, {
    method: "POST",
    credentials: "same-origin",
    headers: { "content-type": "application/json" },
    body: JSON.stringify(body),
  })
  if (!resp.ok) throw await refusal(resp)
  return (await resp.json()) as T
}

const gitUrl = (sessionId: string, action: string) =>
  `/api/v1/sessions/${encodeURIComponent(sessionId)}/git/${action}`

export const git = {
  stage: (sessionId: string, path: string) =>
    postGitJson<LeftOut>(gitUrl(sessionId, "stage"), { path }),
  unstage: (sessionId: string, path: string) =>
    postGit(gitUrl(sessionId, "unstage"), { path }),
  // Stages all paths in one git call and one changed-files broadcast.
  stageMany: (sessionId: string, paths: string[]) =>
    postGitJson<BatchResult>(gitUrl(sessionId, "stage-files"), { paths }),
  unstageMany: (sessionId: string, paths: string[]) =>
    postGitJson<BatchResult>(gitUrl(sessionId, "unstage-files"), { paths }),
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
    failed: { path: string; message: string }[]
    stopped?: { message: string; unsent: number }
  }> => {
    const done: string[] = []
    const deleted: Record<string, number> = {}
    const failed: { path: string; message: string }[] = []
    for (const [index, path] of paths.entries()) {
      try {
        const answer = await postGitJson<{ files_deleted?: number }>(
          gitUrl(sessionId, "discard"),
          { path, ...(confirmations[path] ?? { kind: "file" }) },
        )
        done.push(path)
        if (typeof answer.files_deleted === "number") deleted[path] = answer.files_deleted
      } catch (err) {
        if (isRowDriven(err)) {
          const stopped = { message: err.message, unsent: paths.length - index }
          return { done, deleted, failed, stopped }
        }
        failed.push({
          path,
          message: err instanceof Error ? err.message : "discard failed",
        })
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
    const answer = await postGitJson<{ files_deleted?: number }>(
      gitUrl(sessionId, "discard"),
      { path, ...confirmation },
    )
    return answer.files_deleted
  },
  commit: (sessionId: string, message: string) =>
    postGit(gitUrl(sessionId, "commit"), { message }),
  // Triggers an immediate changed-files recompute without mutating git state.
  refreshChanges: (sessionId: string) =>
    postGit(gitUrl(sessionId, "refresh-changes"), {}),
  push: (sessionId: string) =>
    postGit(gitUrl(sessionId, "push"), {}, { scopeToConnection: true }),
  pull: (sessionId: string) =>
    postGit(gitUrl(sessionId, "pull"), {}, { scopeToConnection: true }),
}
