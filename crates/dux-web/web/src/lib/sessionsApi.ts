// Scoped REST client for agent-session mutations; sends the connection id
// so server operation status routes back to this client.

import { forceConnectedQuery } from "./attached"
import {
  type AnswerRead,
  ReplyError,
  answerRead,
  createJsonRequest,
  refusedReplyError,
} from "./jsonRequest"
import type { BranchOrigin, NotLooked } from "./deleteAgent"
import type { Prose } from "./prose"
import { type Accepted, type Outcome, acceptedOr, send } from "./reply"
import type { PrBranchesView, PrKeyView, StartupLogContent, StartupLogsList } from "./types"

// Failed sessions REST call: `body` holds any parsed JSON payload (e.g. the
// existing-branch 409).
export class SessionsApiError extends ReplyError {
  readonly body: unknown

  constructor(message: string, status: number, body: unknown, read: AnswerRead) {
    super(message, status, read)
    this.name = "SessionsApiError"
    this.body = body
  }
}

// Discriminated create payload; without `use_existing_branch`, an existing
// branch returns a confirmable 409.
export type CreateSessionBody =
  | {
      kind: "new"
      project_id: string
      name?: string
      copy_uncommitted_changes?: boolean
      use_existing_branch?: boolean
    }
  | { kind: "fork"; session_id: string; name?: string }
  | { kind: "from_worktree"; project_id: string; worktree_path: string; name?: string }
  | {
      kind: "from_pr"
      project_id: string
      pr: string
      name?: string
      // The user's agreement to a review copy of the pull request, and the
      // identifier of the warning it answers (from the server's refusal).
      review_copy?: boolean
      review_copy_warned?: string
      ask_id?: string
    }
  // Standalone agent: carries no project, and is the only kind that sets
  // `provider` directly (others inherit their project's default).
  | {
      kind: "standalone"
      folder: string
      name?: string
      provider?: string
    }
  // Standalone agent in a server-created folder named after `name`.
  | {
      kind: "standalone_new_folder"
      name: string
      provider?: string
    }

// Parsed 409 body asking whether to attach a new agent to an existing branch.
export interface ExistingBranchConflict {
  name: string
  location: "local" | "remote"
}

/** Extract the existing-branch conflict from a create error, or null. */
export function existingBranchConflict(e: unknown): ExistingBranchConflict | null {
  if (
    e instanceof SessionsApiError &&
    e.reason === "existing-branch" &&
    e.body !== null &&
    typeof e.body === "object" &&
    "existing_branch" in e.body
  ) {
    const eb = (e.body as { existing_branch: unknown }).existing_branch
    if (
      eb !== null &&
      typeof eb === "object" &&
      "name" in eb &&
      "location" in eb &&
      typeof (eb as { name: unknown }).name === "string"
    ) {
      const loc = (eb as { location: unknown }).location
      return {
        name: (eb as { name: string }).name,
        location: loc === "remote" ? "remote" : "local",
      }
    }
  }
  return null
}

// PATCH body for a session. Every field is optional; an omitted field is left
// untouched. Setting `provider` triggers a pending reconnect server-side.
export interface PatchSessionBody {
  title?: string
  // Also rename the git branch to `title`; read only with a `title`.
  rename_branch?: boolean
  provider?: string
  auto_reopen?: boolean
}

function parseJsonOrNull(text: string): unknown {
  if (!text) return null
  try {
    return JSON.parse(text)
  } catch {
    return null
  }
}

const sessionUrl = (id: string) => `/api/v1/sessions/${encodeURIComponent(id)}`

const request = createJsonRequest(
  (message, status, responseText, read) =>
    new SessionsApiError(message, status, parseJsonOrNull(responseText), read),
)

/** The error a change's reply is read as when dux did not take it, or took it
 * under a record that has already failed. */
function changeError(outcome: Outcome<unknown>): Error {
  return refusedReplyError(
    outcome,
    (failed) =>
      new SessionsApiError(
        failed.message,
        failed.reply.status,
        parseJsonOrNull(failed.reply.text),
        answerRead(failed),
      ),
  )
}

/** Sends a change dux answers at once with what it made or the record that
 * follows it. */
async function sendTaken(path: string, body: unknown): Promise<Accepted> {
  const outcome = await send("POST", path, { change: true, json: body, connection: true })
  return acceptedOr(outcome, changeError)
}

/** What a change to an agent's pull requests came to: `saved`, or `unsaved`
 * when dux made it and could not save it, which `said`, dux's sentence, tells. */
export type PullRequestChange = { kind: "saved" } | { kind: "unsaved"; said: string | Prose }

async function sendPullRequestChange(
  method: string,
  path: string,
  body: unknown,
): Promise<PullRequestChange> {
  const outcome = await send(method, path, { change: true, json: body, connection: true })
  if (outcome.kind === "partly-done") {
    return { kind: "unsaved", said: answerRead(outcome).said ?? outcome.message }
  }
  if (!outcome.taken || outcome.kind === "failed") throw changeError(outcome)
  return { kind: "saved" }
}

// Server resolution of a typed PR reference; `repository` omits the host
// when unnamed rather than defaulting to github.com.
export interface ResolvedPullRequestReference {
  repository: string | null
  number: number | null
  projects: { id: string; name: string }[]
  // Projects the server could not inspect; treated as unknown rather than
  // non-matches when `projects` is empty.
  uninspected_count: number
  uninspected_summary: string | null
  // Present on a zero-match answer when the repository could be cloned: the address
  // dux would clone from and the pull request's facts as `gh` just reported them.
  clone?: PullRequestCloneOffer
  // Present instead when an offer was possible but `gh` could not look the pull
  // request up: the lookup's own sentence.
  clone_unavailable?: string
}

export interface PullRequestCloneOffer {
  address: string
  host: string
  owner_repo: string
  number: number
  title: string
  state: string
  head_branch: string
  // The pull request's head commit, when `gh` reported it.
  head_oid?: string
  review_copy: ReviewCopyOutlook
}

// Whether the agent will need a review copy, told before anything is cloned or
// added. `reason` and `copy_branch` travel back with the user's agreement.
export type ReviewCopyOutlook =
  | { state: "not_needed" }
  | { state: "unknown" }
  | {
      state: "needed"
      reason: string
      branch: string
      copy_branch: string
      warning: Prose
    }
  | { state: "no_free_name"; reason: string; branch: string; message: Prose }

// What a folder holds for the pull request's repository. For a checkout,
// `review_copy` replaces the offer's: it is computed against that folder.
export interface PullRequestCloneDestination {
  state: "free" | "checkout"
  path: string
  review_copy?: ReviewCopyOutlook
}

// One branch the delete dialog offers, pinned to the commit a tick deletes, and
// who the server judged made it.
export interface OfferedBranch {
  name: string
  oid: string
  origin: BranchOrigin
}

type UnpushedPayload = { count: number; has_remote_refs: boolean }

// Reply from `GET /api/v1/sessions/:id/branch-unpushed`: current branch,
// other visited branches, unpushed counts, and uncommitted file count.
export interface BranchOffer {
  // The branch the worktree was on when this was read.
  current_name: string
  current: OfferedBranch | null
  current_unpushed: UnpushedPayload | null
  current_unpushed_error: string | null
  others: OfferedBranch[]
  others_unpushed: UnpushedPayload | null
  others_unpushed_error: string | null
  // What ticking both boxes loses.
  both_unpushed: UnpushedPayload | null
  both_unpushed_error: string | null
  // Branches the agent was on that are the project's own: offered in no box,
  // and never deleted.
  protected: string[]
  // How many files in the worktree are not committed, which removing the
  // worktree deletes, or why git could not look, or the folder dux does not
  // look in and why.
  uncommitted_files: number | null
  uncommitted_files_error: string | null
  uncommitted_files_unlooked?: NotLooked | null
}

export type UncommittedFiles = Pick<
  BranchOffer,
  "uncommitted_files" | "uncommitted_files_error" | "uncommitted_files_unlooked"
>

// One delete-dialog branch box answer: pinned `{name, oid}` entries when
// ticked, or `unchecked` when no offer was available (server keeps all).
export interface BranchBoxAnswer {
  delete: boolean
  branches: { name: string; oid: string }[]
  unchecked?: "pending" | "failed" | "not_offered"
  // Every branch the box showed, ticked or not.
  offered?: string[]
}

// What the delete dialog says of a standalone agent's folder: whether dux created it and,
// if so, how many files it holds and which other agent uses it, which keeps the folder.
export interface FolderFilesReply {
  created_by_dux: boolean
  files:
    | { state: "counted"; count: number }
    | { state: "missing" }
    | { state: "unreadable" }
    | null
  shared_with?: string | null
}

// Home-shortened destination for a new standalone agent and whether its
// folder is already taken on disk or by another agent (`taken_by_agent`).
export interface NewAgentFolderReply {
  root_label: string
  folder_label: string | null
  taken: boolean
  taken_by_agent?: string | null
}

// Both boxes' answers. Both are always sent: a box left out means nobody was
// asked, and the server would then apply its own default.
export interface DeleteBranchAnswers {
  current: BranchBoxAnswer
  others: BranchBoxAnswer
}

export const sessionsApi = {
  // Live tabs for an agent (bypasses workspace snapshot lag); 404 if gone.
  liveTabs: (id: string) =>
    request<{ tabs: { id: string }[] }>("GET", sessionUrl(id), undefined, { read: true }),
  // 201 with the agent when the create ended at once, else 202 with its record.
  create: (body: CreateSessionBody) => sendTaken("/api/v1/sessions", body),
  // Always 202 with the create's record.
  createFollowed: (body: CreateSessionBody) => sendTaken("/api/v1/sessions?operation=1", body),
  // Read-only PR reference lookup; validation refusals return 400.
  resolvePullRequest: (reference: string) =>
    request<ResolvedPullRequestReference>(
      "POST",
      "/api/v1/pull-requests/resolve",
      { reference },
      { read: true },
    ),
  // Say what a folder holds for the pull request's repository. A read: it
  // creates nothing, and a refusal is a 400 with the sentence to show.
  checkCloneDestination: (body: {
    path: string
    host: string
    owner_repo: string
    number: number
    head_branch: string
    head_oid?: string
  }) =>
    request<PullRequestCloneDestination>(
      "POST",
      "/api/v1/pull-requests/clone-destination",
      body,
      { read: true },
    ),
  // `branches` is omitted from the body when `null` (no branch boxes shown);
  // `deleteFolder` is omitted from the query when `null` (no folder box shown).
  remove: (
    id: string,
    deleteWorktree: boolean,
    branches: DeleteBranchAnswers | null,
    accepted: readonly string[] | null = null,
    deleteFolder: boolean | null = null,
  ) =>
    request<void>(
      "DELETE",
      `${sessionUrl(id)}?delete_worktree=${deleteWorktree}` +
        (deleteFolder === null ? "" : `&delete_folder=${deleteFolder}`) +
        forceConnectedQuery(accepted, false),
      branches === null ? undefined : { branches },
    ),
  folderFiles: (id: string) =>
    request<FolderFilesReply>(
      "GET",
      `${sessionUrl(id)}/folder-files`,
      undefined,
      { read: true },
    ),
  newAgentFolder: (name: string) =>
    request<NewAgentFolderReply>(
      "GET",
      `/api/v1/standalone-agents/new-folder?name=${encodeURIComponent(name)}`,
      undefined,
      { read: true },
    ),
  branchUnpushed: (id: string) =>
    request<BranchOffer>(
      "GET",
      `${sessionUrl(id)}/branch-unpushed`,
      undefined,
      { read: true },
    ),
  // How many files in the agent's worktree are not committed, on its own: no
  // branch is read, so asking leaves the delete that follows as it was.
  uncommittedFiles: (id: string) =>
    request<UncommittedFiles>(
      "GET",
      `${sessionUrl(id)}/uncommitted-files`,
      undefined,
      { read: true },
    ),
  // Whether renaming leaves a pushed remote branch (`null` if git could not tell).
  branchPushed: (id: string) =>
    request<{ pushed: boolean | null }>(
      "GET",
      `${sessionUrl(id)}/branch-pushed`,
      undefined,
      { read: true },
    ),
  patch: async (id: string, body: PatchSessionBody) => {
    const outcome = await send<{ provider_change?: string }>(
      "PATCH",
      sessionUrl(id),
      { change: true, json: body, connection: true },
    )
    const accepted = acceptedOr(outcome, changeError)
    return { accepted, body: (outcome.body ?? {}) as { provider_change?: string } }
  },
  // Reconnect, kill, recreate the working copy and rerun the startup command
  // answer what dux took, done or under the record whose end dux's status
  // tells; one whose record had already failed throws `RecordFailedError`.
  reconnect: (id: string, force: boolean, accepted: readonly string[] | null = null) =>
    sendTaken(`${sessionUrl(id)}/reconnect` + forceConnectedQuery(accepted, true), { force }),
  // Detaches the agent by stopping its processes (does not delete it);
  // `force` skips the shutdown grace period.
  kill: (id: string, force = false, accepted: readonly string[] | null = null) =>
    sendTaken(`${sessionUrl(id)}/kill` + forceConnectedQuery(accepted, true), { force }),
  // Recreates a missing worktree; `restartTabs` stops non-following tabs and
  // returns 409 if another client is attached without `accepted`.
  recreateWorkingCopy: (
    id: string,
    restartTabs: boolean,
    accepted: readonly string[] | null = null,
  ) =>
    sendTaken(
      `${sessionUrl(id)}/recreate-working-copy` + forceConnectedQuery(accepted, true),
      { restart_tabs: restartTabs },
    ),
  // Attaches a PR reference: 202 with the record of its lookup, or a refusal.
  attachPullRequest: (id: string, pr: string) => sendTaken(`${sessionUrl(id)}/pull-requests`, { pr }),
  // Detach, hide, show again, sort, move and order are synchronous: the info
  // status rides the stream, a change dux did not make is refused by its
  // reason, and the changed list arrives with the next workspace document.
  detachPullRequest: (id: string, pr: PrKeyView) =>
    sendPullRequestChange("POST", `${sessionUrl(id)}/pull-requests/detach`, pr),
  hidePullRequest: (id: string, pr: PrKeyView) =>
    sendPullRequestChange("POST", `${sessionUrl(id)}/pull-requests/hide`, pr),
  showPullRequest: (id: string, pr: PrKeyView) =>
    sendPullRequestChange("POST", `${sessionUrl(id)}/pull-requests/show`, pr),
  setPullRequestSort: (id: string, mode: "automatic" | "manual") =>
    sendPullRequestChange("PUT", `${sessionUrl(id)}/pull-requests/sort`, { mode }),
  movePullRequest: (id: string, pr: PrKeyView, to: "top" | "up" | "down") =>
    sendPullRequestChange("POST", `${sessionUrl(id)}/pull-requests/move`, { pr, to }),
  // The order a drag left the shown pull requests in. It must name exactly
  // the shown set; one that changed meanwhile is refused as stale.
  reorderPullRequests: (id: string, order: PrKeyView[]) =>
    sendPullRequestChange("PUT", `${sessionUrl(id)}/pull-requests/order`, { order }),
  // Asks GitHub about the agent's pull requests now; how it ends rides the
  // status stream, and what changed arrives with the next workspace document.
  refreshPullRequests: (id: string) =>
    sendPullRequestChange("POST", `${sessionUrl(id)}/pull-requests/refresh`, {}),
  pullRequestBranches: (id: string) =>
    request<PrBranchesView>(
      "GET",
      `${sessionUrl(id)}/pull-requests/branches`,
      undefined,
      { read: true },
    ),
  // Flat model: reorder every agent as one global list. `sessionIds` must be the
  // complete session set, in the desired order (the server validates strictly).
  reorderGlobal: (sessionIds: string[]) =>
    request<void>("POST", "/api/v1/sessions/reorder-global", {
      session_ids: sessionIds,
    }),
  rerunStartupCommand: (id: string) =>
    sendTaken(`${sessionUrl(id)}/rerun-startup-command`, undefined),
  // List the agent's startup-command log files (newest first) with the newest
  // file's contents pre-loaded for immediate display.
  startupLogs: (id: string) =>
    request<StartupLogsList>(
      "GET",
      `${sessionUrl(id)}/startup-logs`,
      undefined,
      { read: true },
    ),
  // Read one startup-command log file by name (empty name returns the newest).
  startupLogContent: (id: string, name?: string) =>
    request<StartupLogContent>(
      "GET",
      `${sessionUrl(id)}/startup-logs/content${
        name ? `?name=${encodeURIComponent(name)}` : ""
      }`,
      undefined,
      { read: true },
    ),
}
