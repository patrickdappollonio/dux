import { forceConnectedQuery } from "./attached"
import { createJsonRequest } from "./jsonRequest"
import { NO_TIMEOUT, READ_TIMEOUT_MS } from "./reply"
import type { DeleteWorktreeReply } from "./worktreeDelete"
import type {
  AcceptedOperation,
  BranchChoiceView,
  BranchWarningView,
  DeleteLeftoverFolderReply,
  InspectKind,
  LeftoverFolderWire,
  OperationView,
  ProjectView,
  ProjectWorktreeEntryView,
  StartupLogContent,
  StartupLogsList,
} from "./types"

/** `status` is the HTTP status code, or `0` on a transport failure with no response. */
export class ProjectsApiError extends Error {
  readonly status: number

  constructor(message: string, status: number) {
    super(message)
    this.name = "ProjectsApiError"
    this.status = status
  }
}

// PATCH body for a project's settings. Each scalar is tri-state: omit to leave untouched,
// `null` to clear to the inherited default, a value to set it. `env` replaces wholesale.
export interface PatchProjectBody {
  provider?: string | null
  auto_reopen_agents?: boolean | null
  startup_command?: string | null
  // Only the variables to change: a value sets one, `null` removes it.
  env?: Record<string, string | null>
}

const projectUrl = (id: string) => `/api/v1/projects/${encodeURIComponent(id)}`

const request = createJsonRequest(
  (message, status) => new ProjectsApiError(message, status),
)

export const projectsApi = {
  // Returns 201 `ProjectView` when immediate, or 202 `AcceptedOperation` to track over events.
  create: (body: {
    path: string
    name?: string
    checkout_default?: boolean
    // Creates an empty initial commit for unborn repos (server no-ops if commits exist).
    create_initial_commit?: boolean
    // Runs `git init`, seeds `.gitignore`, and makes an initial commit; outranks `create_initial_commit`.
    init_repo?: boolean
    // Clones into `path` and starts an agent; returns 202 with an operation id (outranked by `pull_request`).
    clone_url?: string
    agent_name?: string
    random_name?: boolean
    // Clones the PR's repo and creates an agent from it; outranks every other flag (ignores `clone_url`).
    pull_request?: { host: string; owner_repo: string; number: number }
    // Adds an existing checkout instead of cloning; valid only with `pull_request`.
    add_existing?: boolean
    // Confirms the review-copy dialog with its shown reason and branch; valid only with `pull_request`.
    review_copy?: boolean
    review_copy_reason?: string
    review_copy_branch?: string
  }) =>
    // The server holds the add open while it waits for the project to appear.
    request<ProjectView | AcceptedOperation>("POST", "/api/v1/projects", body, {
      timeoutMs: NO_TIMEOUT,
    }),
  // Long-polls until the operation settles or `waitSeconds` elapses (server caps at 25s).
  operation: (opId: string, waitSeconds: number) =>
    request<OperationView>(
      "GET",
      `/api/v1/operations/${encodeURIComponent(opId)}?wait_seconds=${waitSeconds}`,
      undefined,
      { timeoutMs: waitSeconds * 1000 + READ_TIMEOUT_MS },
    ),
  remove: (id: string, accepted: readonly string[] | null = null) =>
    request<void>(
      "DELETE",
      projectUrl(id) + forceConnectedQuery(accepted, true),
    ),
  deleteWithWorktrees: (id: string, accepted: readonly string[] | null = null) =>
    request<void>(
      "DELETE",
      `${projectUrl(id)}?delete_worktrees=true` +
        forceConnectedQuery(accepted, false),
    ),
  patch: (id: string, body: PatchProjectBody) =>
    request<void>("PATCH", projectUrl(id), body),
  reorder: (projectIds: string[]) =>
    request<void>("POST", "/api/v1/projects/reorder", { project_ids: projectIds }),
  pull: (id: string) =>
    request<void>("POST", `${projectUrl(id)}/pull`),
  checkoutDefault: (id: string) =>
    request<void>("POST", `${projectUrl(id)}/checkout-default`),
  // Lists branches after a bounded origin fetch; `fetched: false` means origin branches are cached (`fetch_error` explains why).
  branches: (id: string) =>
    request<{
      branches: BranchChoiceView[]
      fetched: boolean
      fetch_error?: string
      // The origin fetch alone may take as long as a read's own deadline.
    }>("GET", `${projectUrl(id)}/branches`, undefined, { timeoutMs: 2 * READ_TIMEOUT_MS }),
  // Accepted immediately; outcome arrives on the status stream (400 carries the refusal reason).
  changeBaseBranch: (id: string, branch: string) =>
    request<void>(
      "POST",
      `${projectUrl(id)}/base-branch`,
      { branch },
    ),
  // Older servers omit `leftovers`.
  worktrees: (id: string) =>
    request<{
      entries: ProjectWorktreeEntryView[]
      leftovers?: LeftoverFolderWire[]
    }>(
      "GET",
      `${projectUrl(id)}/worktrees`,
    ),
  // Server returns 404 if not a managed worktree, 409 if held by an agent; reply reports whether `git branch -D` succeeded.
  deleteWorktree: (id: string, worktreePath: string, deleteBranch: boolean) =>
    request<DeleteWorktreeReply>(
      "DELETE",
      `${projectUrl(id)}/worktrees?path=${encodeURIComponent(worktreePath)}&delete_branch=${deleteBranch}`,
      undefined,
      // Answered once the folder is gone, after waiting for whatever holds it.
      { timeoutMs: NO_TIMEOUT },
    ),
  // Decided outcomes (including refusals) return 200 with details; 404/400 carries a plain reason.
  deleteLeftoverFolder: (id: string, path: string, deleteBranches: string[]) =>
    request<DeleteLeftoverFolderReply>(
      "POST",
      `${projectUrl(id)}/leftover-folders/delete`,
      { path, delete_branches: deleteBranches },
      // Answered once the folder is gone, however large it was.
      { timeoutMs: NO_TIMEOUT },
    ),
  worktreeCounts: () =>
    request<{ counts: Record<string, number> }>(
      "GET",
      "/api/v1/projects/worktree-counts",
    ),
  // Project-wide runs, newest first with newest content preloaded (unlike agent-scoped `sessionsApi.startupLogs`).
  startupLogs: (id: string) =>
    request<StartupLogsList>(
      "GET",
      `${projectUrl(id)}/startup-logs`,
    ),
  // Omitting `name` returns the newest run in the project.
  startupLogContent: (id: string, name?: string) =>
    request<StartupLogContent>(
      "GET",
      `${projectUrl(id)}/startup-logs/content${
        name ? `?name=${encodeURIComponent(name)}` : ""
      }`,
    ),
  inspectPath: (path: string) =>
    request<{
      // Omitted by older servers (store defaults to `"repo"`).
      kind?: InspectKind
      // Enclosing repo root for `"repo_subdir"`; null/absent inside `.git`.
      repo_root?: string | null
      // Starter `.gitignore` directory matches for `"plain"` folders; absent when empty.
      gitignore_candidates?: string[]
      current_branch: string | null
      warning: BranchWarningView | null
      // False on unborn HEAD; omitted by older servers (store defaults to true).
      has_commits?: boolean
    }>("GET", `/api/v1/projects/inspect?path=${encodeURIComponent(path)}`),
}
