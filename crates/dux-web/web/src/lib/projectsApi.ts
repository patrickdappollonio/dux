import { forceConnectedQuery } from "./attached"
import { type AnswerRead, ReplyError, createJsonRequest, refusalAs } from "./jsonRequest"
import type { Prose } from "./prose"
import {
  type NamedProgram,
  type QuestionId,
  type StopProgramsAsk,
  readStopProgramsAsk,
} from "./stopPrograms"
import { type Accepted, type Outcome, acceptedOr, send, statedMessage } from "./reply"
import type { DeleteWorktreeReply } from "./worktreeDelete"
import type {
  BranchChoiceView,
  BranchWarningView,
  DeleteLeftoverFolderReply,
  InspectKind,
  LeftoverFolderWire,
  OperationView,
  PersonsWorktreeView,
  ProjectWorktreeEntryView,
  StartupLogContent,
  StartupLogsList,
} from "./types"

export class ProjectsApiError extends ReplyError {
  /** The question a worktree removal kept for the programs in it puts, or null. */
  readonly stopPrograms: StopProgramsAsk | null

  constructor(
    message: string,
    status: number,
    read: AnswerRead,
    stopPrograms: StopProgramsAsk | null = null,
  ) {
    super(message, status, read)
    this.name = "ProjectsApiError"
    this.stopPrograms = stopPrograms
  }
}

function askInBody(text: string): StopProgramsAsk | null {
  if (!text) return null
  try {
    return readStopProgramsAsk((JSON.parse(text) as { ask?: unknown } | null)?.ask)
  } catch {
    return null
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
  (message, status, responseText, read) =>
    new ProjectsApiError(message, status, read, askInBody(responseText)),
)

/** What became of a settings save dux took: `saved`; `still-writing`, whose
 * end dux tells in its own status; `unrecorded`, whose sentence `said` gives;
 * or `stopped-writing`, with dux's sentence in `said` (null when the record
 * gave none), the field it stopped at in `field` (null when it named none),
 * the fields it wrote in `done`, the ones it never attempted in `notTried`,
 * the record dux's status would end in `operation` (null when none), and
 * `endedPartly` true when that record has already ended with only part of the
 * save made. */
export type ProjectSaveTaken =
  | { kind: "saved" }
  | { kind: "still-writing" }
  | { kind: "unrecorded"; said: string }
  | {
      kind: "stopped-writing"
      said: string | Prose | null
      field: string | null
      done: string[]
      notTried: string[]
      operation: string | null
      endedPartly: boolean
    }

async function patchSettings(id: string, body: PatchProjectBody): Promise<ProjectSaveTaken> {
  const outcome = await send("PATCH", projectUrl(id), { change: true, json: body, connection: true })
  if (!outcome.taken) {
    throw changeError(outcome)
  }
  if (outcome.kind === "done") return { kind: "saved" }
  const wroteStoppedField = outcome.record?.state === "succeeded"
  const endedPartly =
    outcome.record?.state === "succeeded" || outcome.record?.state === "partial"
  const done = outcome.stopped?.done ?? []
  const stopped = {
    said: outcome.message.trim() === "" ? null : outcome.prose,
    field: outcome.field,
    done:
      wroteStoppedField && outcome.field !== null ? [...done, outcome.field] : done,
    notTried: outcome.stopped?.notTried ?? [],
    operation: endedPartly ? outcome.operation : null,
    endedPartly,
  }
  if (outcome.kind === "partly-done") return { kind: "stopped-writing", ...stopped }
  // A record that already failed is a refusal the form keeps open, never a
  // save still being written.
  if (outcome.kind === "failed") throw changeError(outcome)
  if (outcome.kind === "running" && outcome.withoutRecord) {
    return { kind: "unrecorded", said: statedMessage(outcome) ?? "" }
  }
  return { kind: "still-writing" }
}

/** The error a reply is read as when dux did not take it, or took it under a
 * record that has already failed. */
const changeError = refusalAs(
  (message, status, read) => new ProjectsApiError(message, status, read),
)

/** What deleting a project with its worktrees does with each of its agents'
 * worktrees (mirrors `DeleteWorktreesPlan`): full paths, each worktree once. */
export interface DeleteWorktreesPlan {
  /** dux's worktrees the delete removes. */
  removed: string[]
  /** dux's worktrees it keeps, as one the person made is inside. */
  holding: string[]
  /** dux's worktrees it keeps, as another worktree is inside. */
  holding_others: string[]
  /** The person's worktrees the project's agents run in. */
  persons: string[]
  /** For each agent whose worktree goes and whose branches go with it, the
   * commits only those branches hold (mirrors `LostCommitsView`). */
  lost_commits: LostCommitsView[]
}

/** What a project delete loses in commits with one agent's branches. */
export interface LostCommitsView {
  session_id: string
  /** Commits on no branch that stays and no remote; `null` when git could not count. */
  count: number | null
  has_remote_refs: boolean | null
  /** git's reason when it could not count; `null` when it could. */
  error: string | null
}

/** The body of `POST /api/v1/projects`. */
export interface CreateProjectBody {
  path: string
  name?: string
  checkout_default?: boolean
  // Creates an empty initial commit for unborn repos (server no-ops if commits exist).
  create_initial_commit?: boolean
  // Runs `git init`, seeds `.gitignore`, and makes an initial commit; outranks `create_initial_commit`.
  init_repo?: boolean
  // Clones into `path` and starts an agent (outranked by `pull_request`).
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
}

/** An add dux took; `project` is the id of the project its answer says it
 * made, or null when the answer names none (yet). */
export type ProjectAddTaken = Accepted & { project: string | null }

async function createProject(body: CreateProjectBody): Promise<ProjectAddTaken> {
  const outcome = await send("POST", "/api/v1/projects", { change: true, json: body, connection: true })
  return { ...acceptedOr(outcome, changeError), project: madeProject(outcome) }
}

/** The project an add's answer names: the first id its record lists as
 * created, or the project a 201 holds. */
function madeProject(outcome: Outcome<unknown>): string | null {
  if (outcome.record !== null) return outcome.record.created?.[0] ?? null
  const body = outcome.body as { id?: unknown } | null | undefined
  return outcome.kind === "done" && typeof body?.id === "string" ? body.id : null
}

export const projectsApi = {
  // 201 with the project when the add ended at once, else 202 with its record.
  create: createProject,
  // Long-polls until the operation settles or `waitSeconds` elapses (server caps at 25s).
  operation: (opId: string, waitSeconds: number) =>
    request<OperationView>(
      "GET",
      `/api/v1/operations/${encodeURIComponent(opId)}?wait_seconds=${waitSeconds}`,
      undefined,
      { read: true },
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
  patch: patchSettings,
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
    }>("GET", `${projectUrl(id)}/branches`, undefined, { read: true }),
  // What the create dialog warns of before a new agent, read from the checkout and the last fetch.
  newAgentOutlook: (id: string) =>
    request<{ copy_changes_warning: Prose | null; uncommitted_files?: number | null }>(
      "GET",
      `${projectUrl(id)}/new-agent-outlook`,
      undefined,
      { read: true },
    ),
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
      persons: PersonsWorktreeView[]
      unknown: PersonsWorktreeView[]
    }>(
      "GET",
      `${projectUrl(id)}/worktrees`,
      undefined,
      { read: true },
    ),
  // 200 when removed; non-2xx with x-dux-done when partly made (e.g. branch refused or folder left).
  // `makerUnknown` says the person confirmed removing a worktree dux cannot tell it made.
  deleteWorktree: (
    id: string,
    worktreePath: string,
    deleteBranch: boolean,
    makerUnknown = false,
  ) =>
    request<DeleteWorktreeReply>(
      "DELETE",
      `${projectUrl(id)}/worktrees?path=${encodeURIComponent(worktreePath)}&delete_branch=${deleteBranch}${makerUnknown ? "&maker_unknown=true" : ""}`,
    ),
  // Which of the project's agents' worktrees a delete with its worktrees removes and which it keeps.
  deleteWorktreesPlan: (id: string) =>
    request<DeleteWorktreesPlan>(
      "GET",
      `${projectUrl(id)}/delete-worktrees`,
      undefined,
      { read: true },
    ),
  // 200 with the busy's key once the named programs are being stopped; how it ends rides the status stream.
  // `accepted` goes ahead over exactly the attached devices a refusal named.
  stopProgramsAndDeleteWorktree: (
    id: string,
    asked: QuestionId,
    folder: string,
    deleteBranch: boolean,
    makerUnknown: boolean,
    programs: NamedProgram[],
    accepted: readonly string[] | null = null,
  ) =>
    request<{ key: string | null }>(
      "POST",
      `${projectUrl(id)}/worktrees/stop-programs` + forceConnectedQuery(accepted, true),
      { asked, folder, delete_branch: deleteBranch, maker_unknown: makerUnknown, programs },
    ),
  // Whether question `asked` about the worktree's programs still stands; `unknown` when dux cannot tell.
  stopProgramsStanding: (id: string, folder: string, asked: QuestionId) =>
    request<{ standing: "stands" | "settled" | "unknown" }>(
      "GET",
      `${projectUrl(id)}/worktrees/stop-programs/standing?folder=${encodeURIComponent(folder)}&run=${encodeURIComponent(asked.run)}&turn=${asked.turn}`,
      undefined,
      { read: true },
    ).then((reply) => reply.standing),
  // 200 once the keep is under way, 409 `changed` when the question `asked` was settled since; its busy and its final, which says what became of the worktree, ride the status stream.
  keepWorktree: (id: string, asked: QuestionId, folder: string) =>
    request<void>("POST", `${projectUrl(id)}/worktrees/keep`, { asked, folder }),
  // 200 when removed; non-2xx with x-dux-done when partly made, else a structured refusal or failure.
  deleteLeftoverFolder: (id: string, path: string, deleteBranches: string[]) =>
    request<DeleteLeftoverFolderReply>(
      "POST",
      `${projectUrl(id)}/leftover-folders/delete`,
      { path, delete_branches: deleteBranches },
    ),
  worktreeCounts: () =>
    request<{ counts: Record<string, number> }>(
      "GET",
      "/api/v1/projects/worktree-counts",
      undefined,
      { read: true },
    ),
  // Project-wide runs, newest first with newest content preloaded (unlike agent-scoped `sessionsApi.startupLogs`).
  startupLogs: (id: string) =>
    request<StartupLogsList>(
      "GET",
      `${projectUrl(id)}/startup-logs`,
      undefined,
      { read: true },
    ),
  // Omitting `name` returns the newest run in the project.
  startupLogContent: (id: string, name?: string) =>
    request<StartupLogContent>(
      "GET",
      `${projectUrl(id)}/startup-logs/content${
        name ? `?name=${encodeURIComponent(name)}` : ""
      }`,
      undefined,
      { read: true },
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
    }>("GET", `/api/v1/projects/inspect?path=${encodeURIComponent(path)}`, undefined, {
      read: true,
    }),
}
