// HTTP client and wire normalizer for the `/api/v1/workspace` spine document
// (refreshed on `projects.changed` / `sessions.changed` over `/ws/events`).
import type { AgentWorkspaceWire } from "@/lib/agentWorkspace"
import { stripBidiControls } from "@/lib/bidi"
import type {
  AgentTabView,
  ClosingTerminalView,
  PrView,
  ProjectView,
  SessionView,
  SidebarModel,
  TerminalView,
} from "./types"
import { type AnswerRead, ReplyError, answerRead, replyErrorAs } from "./jsonRequest"
import { jsonBodyOr, send } from "./reply"

export interface Spine {
  /** Server-monotonic revision for ordering REST fetches against pushed frames
   * (meaningless across restarts; absent on older servers, which apply unguarded). */
  rev?: number
  /** Delivery-time server run clock (header on GET, frame field on push),
   * recorded only when the document is applied (`lib/serverClock.ts`). */
  clock?: number
  /** Ownership epoch matching `input_owner` fields (shared with `connected` and
   * `pty.owner` frames; meaningless across server restarts). */
  owners_epoch?: number
  /** Every known project, in display order. */
  projects: ProjectView[]
  /** Every agent session, in display order. */
  sessions: SessionView[]
  /** All companion terminals ordered by `sort_order`, each carrying its own
   * tagged `owner` rather than inheriting ownership from a parent collection. A
   * closed terminal is in `closing_terminals` instead. */
  terminals: TerminalView[]
  /** The terminals a person closed whose shell has not exited yet, in the same
   * base order. Absent when none. */
  closing_terminals?: ClosingTerminalView[]
  /** Core-computed sidebar grouping (projects, sessions, and orphans). */
  sidebar: SidebarModel
}

/** Failed spine fetch (`status` is the HTTP status, or `0` on transport failure). */
export class WorkspaceFetchError extends ReplyError {
  constructor(message: string, status: number, read: AnswerRead = answerRead(null)) {
    super(message, status, read)
    this.name = "WorkspaceFetchError"
  }
}

export async function fetchWorkspace(): Promise<Spine> {
  const outcome = await send<RawWorkspace>("GET", "/api/v1/workspace", { change: false })
  const raw = jsonBodyOr(
    outcome,
    replyErrorAs((message, status, read) => new WorkspaceFetchError(message, status, read)),
  )
  const workspace = normalizeWorkspace(raw)
  return withClock(
    workspace,
    Number(outcome.reply.headers?.get(RUN_CLOCK_HEADER) ?? Number.NaN),
  )
}

/** `workspace` with the run clock its delivery carried, when it carried one. */
export function withClock(workspace: Spine, clock: unknown): Spine {
  return typeof clock === "number" && Number.isFinite(clock)
    ? { ...workspace, clock }
    : workspace
}

const RUN_CLOCK_HEADER = "x-dux-run-clock"

/** Wire workspace payload from any server version (optional fields and legacy
 * nested terminals intact) before `normalizeWorkspace`. */
export type RawWorkspace = Omit<
  Spine,
  "sessions" | "projects" | "terminals"
> & {
  projects: Array<ProjectView & { terminals?: LegacyTerminal[] }>
  terminals?: RawTerminal[]
  sessions: Array<
    Omit<
      SessionView,
      | "tabs"
      | "needs_attention"
      | "typing"
      | "last_focused_tab"
      | "workspace"
      | "slot_tab_id"
    > & {
      tabs?: RawTab[]
      slot_tab_id?: string
      needs_attention?: boolean
      typing?: boolean
      last_focused_tab?: string | null
      terminals?: LegacyTerminal[]
      /** Tagged workspace; absent on older servers where every agent was managed. */
      workspace?: AgentWorkspaceWire
      /** Legacy flat git fields from older servers; stripped during normalization. */
      project_id?: string
      branch_name?: string
      initial_branch?: string
      source_branch?: string
      worktree_path?: string
      branch_provenance?: "created" | "attached" | "adopted" | "unknown"
    }
  >
}

// Degrades legacy flat fields and unknown future kinds to `managed` here (rather
// than throwing in `matchWorkspace` during render) so unknown worktrees aren't misclassified as user folders.
function normalizeSessionWorkspace(
  raw: RawWorkspace["sessions"][number],
): AgentWorkspaceWire {
  if (raw.workspace) {
    if (
      raw.workspace.kind === "managed" ||
      raw.workspace.kind === "folder" ||
      raw.workspace.kind === "external"
    ) {
      return raw.workspace
    }
    const unknown = raw.workspace as Record<string, unknown>
    const str = (key: string) =>
      typeof unknown[key] === "string" ? (unknown[key] as string) : ""
    return {
      kind: "managed",
      project_id: str("project_id"),
      branch_name: str("branch_name"),
      initial_branch: str("initial_branch"),
      branch_provenance: "unknown",
      source_branch: str("source_branch"),
      worktree_path: str("worktree_path"),
    }
  }
  return {
    kind: "managed",
    project_id: raw.project_id ?? "",
    branch_name: raw.branch_name ?? "",
    initial_branch: raw.initial_branch ?? "",
    // Servers omitting provenance delete the branch unconditionally, matching "created".
    branch_provenance: raw.branch_provenance ?? "created",
    source_branch: raw.source_branch ?? "",
    worktree_path: raw.worktree_path ?? "",
  }
}

function cleanPrTitle(pr: PrView): PrView {
  return { ...pr, title: stripBidiControls(pr.title) }
}

/** Single pure ingestion boundary shared by REST fetch and WebSocket push;
 * normalizes legacy server omissions and strips bidi controls from PR titles. */
export function normalizeWorkspace(raw: RawWorkspace): Spine {
  return {
    ...raw,
    terminals: ingestTerminals(raw),
    // Drop legacy nested arrays now lifted into `terminals`.
    projects: raw.projects.map(({ terminals: _nested, ...p }) => p),
    sessions: raw.sessions.map((rawSession) => {
      const {
        terminals: _nested,
        // Drop legacy flat git fields now folded into `workspace`.
        project_id: _projectId,
        branch_name: _branchName,
        initial_branch: _initialBranch,
        source_branch: _sourceBranch,
        worktree_path: _worktreePath,
        branch_provenance: _branchProvenance,
        ...s
      } = rawSession
      return {
        ...s,
        ...(s.pr ? { pr: cleanPrTitle(s.pr) } : {}),
        ...(s.prs ? { prs: s.prs.map(cleanPrTitle) } : {}),
        ...(s.prs_hidden ? { prs_hidden: s.prs_hidden.map(cleanPrTitle) } : {}),
        workspace: normalizeSessionWorkspace(rawSession),
        tabs: (s.tabs ?? []).map(normalizeTab),
        needs_attention: s.needs_attention ?? false,
        typing: s.typing ?? false,
        last_focused_tab: s.last_focused_tab ?? null,
        // Session id is the legacy placeholder for the first tab (`slotTabTargetId`).
        slot_tab_id: s.slot_tab_id ?? s.id,
      }
    }),
  }
}

type RawTab = Omit<AgentTabView, "typing"> & { typing?: boolean }
// Older servers omit sort/activity fields; empty timestamps sort as epoch 0.
type RawTerminal = Omit<
  TerminalView,
  "working" | "typing" | "sort_order" | "created_at" | "updated_at" | "list_after"
> & {
  list_after?: string | null
  working?: boolean
  typing?: boolean
  sort_order?: number
  created_at?: string
  updated_at?: string
}

// Older servers nest terminals under their owner without an `owner` field.
type LegacyTerminal = Omit<RawTerminal, "owner">

// Uses top-level `terminals` whenever present (even `[]`); otherwise lifts
// legacy nested session/project terminals and attaches their inferred owner.
function ingestTerminals(raw: {
  terminals?: RawTerminal[]
  sessions: ReadonlyArray<{ id: string; terminals?: LegacyTerminal[] }>
  projects: ReadonlyArray<{ id: string; terminals?: LegacyTerminal[] }>
}): TerminalView[] {
  if (raw.terminals) return raw.terminals.map(normalizeTerminal)
  const nested: TerminalView[] = []
  for (const session of raw.sessions) {
    for (const t of session.terminals ?? []) {
      nested.push(
        normalizeTerminal({
          ...t,
          owner: { kind: "session", session_id: session.id },
        }),
      )
    }
  }
  for (const project of raw.projects) {
    for (const t of project.terminals ?? []) {
      nested.push(
        normalizeTerminal({
          ...t,
          owner: { kind: "project", project_id: project.id },
        }),
      )
    }
  }
  // Restore global `sort_order` across owners (JS sort is stable within ties).
  return nested.sort((a, b) => a.sort_order - b.sort_order)
}

function normalizeTab(t: RawTab): AgentTabView {
  return { ...t, typing: t.typing ?? false }
}

function normalizeTerminal(t: RawTerminal): TerminalView {
  return {
    ...t,
    working: t.working ?? false,
    typing: t.typing ?? false,
    sort_order: t.sort_order ?? 0,
    created_at: t.created_at ?? "",
    updated_at: t.updated_at ?? "",
    list_after: t.list_after ?? null,
  }
}
