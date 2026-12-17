// Mirrors `dux_core::flat_list::order_rows` for the sidebar, collapsed rail, and mobile hub;
// parity is pinned by `crates/dux-core/tests/fixtures/flat_list_cross_language.json`.

import { agentRowKey, terminalRowKey } from "@/hooks/use-reveal-selected-row"
import { sessionLabel } from "@/lib/agentWorkspace"
import {
  compareCodePoints,
  epoch,
  type SortKey as BaseSortKey,
} from "@/lib/sortSessions"
import { reorderById } from "@/lib/reorder"
import { matchWireOwner } from "@/lib/terminalOwner"
import type { SessionView, TerminalView } from "@/lib/types"

export type FlatSortKey = "active" | BaseSortKey | "manual"

export const FLAT_SORT_LABELS: Record<FlatSortKey, string> = {
  active: "Active first",
  updated: "Recently updated",
  created: "Recently created",
  name: "Name (A to Z)",
  // Not offered in the web picker, but displayed when active because the TUI can set it.
  name_desc: "Name (Z to A)",
  manual: "Manual order",
}

export type FlatRow =
  | { kind: "agent"; session: SessionView }
  | { kind: "terminal"; terminal: TerminalView }

export interface FlatRows {
  main: FlatRow[]
  inactive: SessionView[]
}

export function flatRowKey(row: FlatRow): string {
  return row.kind === "agent"
    ? agentRowKey(row.session.id)
    : terminalRowKey(row.terminal)
}

// Mirrors `dux_core::flat_list::is_inactive` (agent status alone, ignoring own terminals;
// used by the PR poller, unlike `inInactiveTail`).
export function isQuietSession(session: SessionView): boolean {
  return session.status !== "active"
}

// Mirrors `dux_core::flat_list::in_inactive_tail`; stopped agents with running terminals stay in main.
export function inInactiveTail(
  session: SessionView,
  hasRunningTerminal: boolean,
): boolean {
  return isQuietSession(session) && !hasRunningTerminal
}

export function isListTerminal(terminal: TerminalView): boolean {
  return matchWireOwner(terminal.owner, {
    session: () => false,
    project: () => true,
    standalone: () => true,
  })
}

// Terminals exist only while running, so presence here implies a running own terminal.
export function sessionsWithOwnTerminal(
  terminals: readonly TerminalView[],
): Set<string> {
  const ids = new Set<string>()
  for (const terminal of terminals) {
    matchWireOwner(terminal.owner, {
      session: (owner) => ids.add(owner.session_id),
      project: () => undefined,
      standalone: () => undefined,
    })
  }
  return ids
}

// Mirrors `dux_core::quiet_tail::quiet_tail_forced_open` (shared test vectors).
// Callers pass trimmed, lowercased queries so case or whitespace variants do not reopen a dismissed tail.
export function quietTailForcedOpen(
  normalizedQuery: string,
  dismissedQuery: string | null,
  hasQuietHit: boolean,
): boolean {
  if (normalizedQuery === "") return false
  if (dismissedQuery === normalizedQuery) return false
  return hasQuietHit
}

// Anchors list terminals against the full stored order so terminals keep their place when their anchor is in the tail.
function interleaveTerminals(
  sessions: readonly SessionView[],
  shownAgents: ReadonlySet<string>,
  listTerminals: readonly TerminalView[],
): FlatRow[] {
  const byAnchor = new Map<string | null, TerminalView[]>()
  for (const terminal of listTerminals) {
    const anchor = terminal.list_after ?? null
    const group = byAnchor.get(anchor)
    if (group) group.push(terminal)
    else byAnchor.set(anchor, [terminal])
  }
  const rows: FlatRow[] = []
  const place = (anchor: string | null) => {
    for (const terminal of byAnchor.get(anchor) ?? []) {
      rows.push({ kind: "terminal", terminal })
    }
    byAnchor.delete(anchor)
  }
  place(null)
  for (const session of sessions) {
    if (shownAgents.has(session.id)) rows.push({ kind: "agent", session })
    place(session.id)
  }
  for (const orphans of byAnchor.values()) {
    for (const terminal of orphans) rows.push({ kind: "terminal", terminal })
  }
  return rows
}

function rowName(row: FlatRow): string {
  // Terminals sort by creation label rather than live title so window renames do not reorder rows.
  return row.kind === "agent"
    ? sessionLabel(row.session).toLowerCase()
    : row.terminal.label.toLowerCase()
}

function rowUpdated(row: FlatRow): number {
  return epoch(row.kind === "agent" ? row.session.updated_at : row.terminal.updated_at)
}

function rowCreated(row: FlatRow): number {
  return epoch(row.kind === "agent" ? row.session.created_at : row.terminal.created_at)
}

function rowHot(row: FlatRow): boolean {
  return row.kind === "agent"
    ? row.session.working || row.session.needs_attention || row.session.turn_failed_unseen === true
    : row.terminal.working || row.terminal.typing
}

// Applies unconfirmed drag state to spine inputs so list surfaces and next-agent selection stay consistent.
export function overlaidListInputs(input: {
  sessions: readonly SessionView[]
  terminals: readonly TerminalView[]
  pendingAgentOrder: string[] | null
  pendingTerminalOrder: string[] | null
  pendingTerminalPlacement?: Readonly<Record<string, string | null>>
}): { sessions: SessionView[]; terminals: TerminalView[] } {
  const sessions = input.pendingAgentOrder
    ? reorderById(input.sessions.slice(), input.pendingAgentOrder)
    : input.sessions.slice()
  const ordered = input.pendingTerminalOrder
    ? reorderById(input.terminals.slice(), input.pendingTerminalOrder)
    : input.terminals.slice()
  const placement = input.pendingTerminalPlacement ?? {}
  const terminals = ordered.map((terminal) =>
    terminal.id in placement
      ? { ...terminal, list_after: placement[terminal.id] }
      : terminal,
  )
  return { sessions, terminals }
}

// Pure; own terminals are not emitted as rows and only keep their agents out of the inactive tail.
export function orderFlatRows(
  sessions: readonly SessionView[],
  terminals: readonly TerminalView[],
  key: FlatSortKey,
): FlatRows {
  const withTerminal = sessionsWithOwnTerminal(terminals)
  const shown = new Set<string>()
  let inactive: SessionView[] = []
  for (const session of sessions) {
    if (inInactiveTail(session, withTerminal.has(session.id))) inactive.push(session)
    else shown.add(session.id)
  }
  let main = interleaveTerminals(sessions, shown, terminals.filter(isListTerminal))

  switch (key) {
    case "active": {
      main = [...main.filter(rowHot), ...main.filter((row) => !rowHot(row))]
      inactive = inactive
        .slice()
        .sort((a, b) => epoch(b.updated_at) - epoch(a.updated_at))
      break
    }
    case "manual":
      break
    case "updated":
      main.sort((a, b) => rowUpdated(b) - rowUpdated(a))
      break
    case "created":
      main.sort((a, b) => rowCreated(b) - rowCreated(a))
      break
    case "name":
      main.sort((a, b) => compareCodePoints(rowName(a), rowName(b)))
      break
    case "name_desc":
      main.sort((a, b) => -compareCodePoints(rowName(a), rowName(b)))
      break
  }
  return { main, inactive }
}

// Picks the next active agent in displayed order when `goneSessionId` disappears, wrapping at the end.
// Returns `null` when no active agent remains.
export function nextActiveSessionId(
  previous: SessionView[],
  current: SessionView[],
  goneSessionId: string,
  key: FlatSortKey,
  terminals: readonly TerminalView[] = [],
): string | null {
  const mainAgents = (sessions: SessionView[]) =>
    orderFlatRows(sessions, terminals, key).main.flatMap((row) =>
      row.kind === "agent" ? [row.session] : [],
    )
  const candidates = mainAgents(current)
    .filter((session) => !isQuietSession(session))
    .map((session) => session.id)
  if (candidates.length === 0) return null
  const candidateSet = new Set(candidates)
  const before = mainAgents(previous).map((session) => session.id)
  const at = before.indexOf(goneSessionId)
  if (at === -1) return candidates[0]
  for (let step = 1; step <= before.length; step++) {
    const id = before[(at + step) % before.length]
    if (candidateSet.has(id)) return id
  }
  return candidates[0]
}

// Mirrors the TUI's `list_drag_baseline`. Callers pass the full unfiltered lists
// rather than a search subset because stored drag order is total.
export function listDragBaseline(
  sessions: readonly SessionView[],
  terminals: readonly TerminalView[],
  key: FlatSortKey,
): FlatRow[] {
  if (key === "manual") {
    return interleaveTerminals(
      sessions,
      new Set(sessions.map((session) => session.id)),
      terminals.filter(isListTerminal),
    )
  }
  const { main, inactive } = orderFlatRows(sessions, terminals, key)
  return [
    ...main,
    ...inactive.map((session): FlatRow => ({ kind: "agent", session })),
  ]
}

// Server mutations for a drop; null or empty fields mean no change.
// `placements` maps moved list terminal ids to their new anchor session id (or null for top).
export interface ListDropPlan {
  agentOrder: string[] | null
  placements: Record<string, string | null>
  terminalOrder: string[] | null
}

// Mirrors the TUI's `apply_list_order`; returns null when moving `activeKey` to `overKey` is a no-op.
// `sessions` and `terminals` must be the stored orders with any in-flight drag overlaid.
export function planListDrop(
  baseline: readonly FlatRow[],
  activeKey: string,
  overKey: string,
  sessions: readonly SessionView[],
  terminals: readonly TerminalView[],
): ListDropPlan | null {
  const from = baseline.findIndex((row) => flatRowKey(row) === activeKey)
  const to = baseline.findIndex((row) => flatRowKey(row) === overKey)
  if (from === -1 || to === -1 || from === to) return null
  const next = baseline.slice()
  const [moved] = next.splice(from, 1)
  next.splice(to, 0, moved)

  const agentOrder = next.flatMap((row) => (row.kind === "agent" ? [row.session.id] : []))
  const stored = sessions.map((session) => session.id)
  const agentsMoved =
    agentOrder.length !== stored.length || agentOrder.some((id, i) => id !== stored[i])

  const placements: Record<string, string | null> = {}
  const listOrder: string[] = []
  let after: string | null = null
  for (const row of next) {
    if (row.kind === "agent") {
      after = row.session.id
      continue
    }
    listOrder.push(row.terminal.id)
    if ((row.terminal.list_after ?? null) !== after) placements[row.terminal.id] = after
  }
  // Preserve agent-owned terminals' existing dock order behind the reordered list terminals.
  const listed = new Set(listOrder)
  const current = terminals.map((terminal) => terminal.id)
  const currentListed = current.filter((id) => listed.has(id))
  const terminalsMoved = listOrder.some((id, i) => id !== currentListed[i])
  const terminalOrder = [...listOrder, ...current.filter((id) => !listed.has(id))]

  if (!agentsMoved && !terminalsMoved && Object.keys(placements).length === 0) {
    return null
  }
  return {
    agentOrder: agentsMoved ? agentOrder : null,
    placements,
    terminalOrder: terminalsMoved ? terminalOrder : null,
  }
}

export interface StateWord {
  label: string
  className: string
}

const FAILED: StateWord = { label: "Failed", className: "text-dux-error" }

export function stateWord(session: SessionView): StateWord {
  // Priority order mirrors `dux_core::row_state::agent_row_state` (pinned by shared test vectors).
  if (session.needs_attention) return { label: "Needs you", className: "text-cyan-100" }
  if (session.turn_failed_unseen) return FAILED
  if (session.status === "active" && session.typing) {
    return { label: "Typing", className: "text-dux-typing" }
  }
  if (session.status === "active" && session.working) {
    return { label: "Working", className: "text-dux-working" }
  }
  if (session.status === "active" && session.turn_failed) return FAILED
  if (session.status === "active") {
    return { label: "Idle", className: "text-muted-foreground" }
  }
  if (session.status === "detached") {
    return { label: "Detached", className: "text-dux-detached" }
  }
  return { label: "Exited", className: "text-muted-foreground" }
}
