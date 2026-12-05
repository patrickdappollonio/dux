import { assertNever } from "@/lib/assertNever"
import {
  ownerKey,
  sameOwner,
  type TerminalOwnerRef,
} from "@/lib/terminalOwner"
import type { TerminalView } from "@/lib/types"

export function terminalsForOwner(
  terminals: readonly TerminalView[],
  owner: TerminalOwnerRef,
): TerminalView[] {
  return terminals.filter((t) => sameOwner(t.owner, owner))
}

// Tabs of `rowId` in server order, or `pending`'s order during an unconfirmed drag.
export function terminalRowTabs(
  terminals: readonly TerminalView[],
  rowId: string,
  pending: Readonly<Record<string, { ids: readonly string[] }>> = {},
): TerminalView[] {
  const tabs = terminals
    .filter((t) => t.row?.id === rowId)
    .sort((a, b) => (a.row?.tab_index ?? 0) - (b.row?.tab_index ?? 0))
  const order = pending[rowId]?.ids
  if (order === undefined) return tabs
  const at = new Map(order.map((id, i) => [id, i]))
  return tabs
    .slice()
    .sort((a, b) => (at.get(a.id) ?? order.length) - (at.get(b.id) ?? order.length))
}

// The terminal row of each terminal id, from every workspace document and from
// each create's answer, which names it before any document lists the terminal.
const rowOfTerminal = new Map<string, string>()

export function noteTerminalRows(terminals: readonly TerminalView[]): void {
  for (const t of terminals) {
    if (t.row !== undefined) rowOfTerminal.set(t.id, t.row.id)
  }
}

export function noteTerminalRow(terminalId: string, rowId: string): void {
  rowOfTerminal.set(terminalId, rowId)
}

export function terminalRowOf(terminalId: string): string | null {
  return rowOfTerminal.get(terminalId) ?? null
}

export function forgetTerminalRows(): void {
  rowOfTerminal.clear()
}

export function ownerHasTerminal(
  terminals: readonly TerminalView[],
  owner: TerminalOwnerRef,
  terminalId: string,
): boolean {
  return terminals.some((t) => t.id === terminalId && sameOwner(t.owner, owner))
}

// Lossless grouping by `ownerKey` (unlike `groupTerminalsByOwner`, which drops standalones).
export function groupTerminalsByOwnerKey(
  terminals: readonly TerminalView[],
): Map<string, TerminalView[]> {
  const groups = new Map<string, TerminalView[]>()
  for (const t of terminals) {
    const key = ownerKey(t.owner)
    const group = groups.get(key)
    if (group) group.push(t)
    else groups.set(key, [t])
  }
  return groups
}

// Deliberately lossy (drops standalone terminals): buckets only project-reachable
// owners for `projectLiveCounts`; use `groupTerminalsByOwnerKey` when every terminal counts.
export interface TerminalsByOwner {
  bySession: Map<string, TerminalView[]>
  byProject: Map<string, TerminalView[]>
}

export function groupTerminalsByOwner(
  terminals: readonly TerminalView[],
): TerminalsByOwner {
  const bySession = new Map<string, TerminalView[]>()
  const byProject = new Map<string, TerminalView[]>()
  const push = (
    map: Map<string, TerminalView[]>,
    key: string,
    t: TerminalView,
  ) => {
    const group = map.get(key)
    if (group) group.push(t)
    else map.set(key, [t])
  }
  for (const t of terminals) {
    const owner = t.owner
    switch (owner.kind) {
      case "session":
        push(bySession, owner.session_id, t)
        break
      case "project":
        push(byProject, owner.project_id, t)
        break
      case "standalone":
        break
      default:
        return assertNever(owner)
    }
  }
  return { bySession, byProject }
}

// Mirrors `dux_core::terminal_title::terminal_foreground_display`; returns `null` when idle.
export function terminalForeground(t: TerminalView): string | null {
  const raw = t.foreground_cmd
  if (raw == null) return null
  const trimmed = raw.trim()
  let cmd = trimmed
  if (trimmed.startsWith("TERM ")) {
    cmd = trimmed.slice("TERM ".length)
  } else if (trimmed.startsWith("term ")) {
    cmd = trimmed.slice("term ".length)
  }
  return cmd.trim().length > 0 ? cmd : null
}

function terminalNumber(label: string): number | null {
  const match = /(\d+)\s*$/.exec(label)
  return match ? Number(match[1]) : null
}

// Mirrors `dux_core::terminal_title::terminal_title`; `siblings` may include `t`
// (skipped by id) for collision disambiguation.
export function terminalTitle(
  t: TerminalView,
  siblings: readonly TerminalView[],
): string {
  const cmd = terminalForeground(t)
  if (cmd == null) return t.label
  const collision = siblings.some(
    (other) => other.id !== t.id && terminalForeground(other) === cmd,
  )
  if (!collision) return cmd
  const n = terminalNumber(t.label)
  return n != null ? `${cmd} (#${n})` : `${cmd} (${t.label})`
}

// True once a previously listed terminal disappears from the spine (404ing).
// A newly created terminal opens before its spine arrives, so `!everListed` keeps retrying.
export function terminalSocketGone(
  listedNow: boolean,
  everListed: boolean,
): boolean {
  return everListed && !listedNow
}

export function spineListsTerminal(
  terminals: readonly TerminalView[] | undefined,
  terminalId: string,
): boolean {
  return terminals?.some((t) => t.id === terminalId) ?? false
}
