// Pure Task Manager row builder joining sampled stats onto the live spine.
// Spine governs existence and order; stats join by id, never by label.

import { formatCount } from "./formatRegularCount"
import { formatBytes, formatCpu } from "./formatStats"
import type { ResourceStatsView } from "./resourcesApi"
import { matchWireOwner, ownerKey } from "./terminalOwner"
import { groupTerminalsByOwnerKey, terminalTitle } from "./terminals"
import type { ProjectView, SessionView, TerminalView } from "./types"
import { sessionLabel } from "@/lib/agentWorkspace"
import { isFirstTab, tabLabels } from "@/lib/agentTabs"

export type TaskRowKind = "dux" | "agent" | "terminal" | "total"

export interface TaskRow {
  /** Stable React key and test handle: `dux`, `total`, `tab:<id>`, `term:<id>`. */
  key: string
  kind: TaskRowKind
  /** The primary display name. The list shortens one too long for its row and
   * keeps the whole of it in a hint. */
  name: string
  /** Secondary text (provider, foreground command), or null. */
  detail: string | null
  /** True for extra agent tabs indented under the slot tab; consumers read
   * `!nested` for slot-ness instead of re-deriving it from ids. */
  nested: boolean
  /** Whether this row offers a Force stop control (dux and TOTAL do not). */
  stoppable: boolean
  /** Accessible name for Force stop, including owning agent and tab position
   * so same-provider sibling tabs stay distinct. */
  stopLabel: string
  /** The owning session, for the stop action. Null for dux/total AND for a
   * project terminal (whose owner is a project, not a session). */
  sessionId: string | null
  /** The owning project, for a project-terminal row. Null everywhere else. */
  projectId: string | null
  /** The tab id or terminal id to act on. Null for dux/total. */
  targetId: string | null
  /** The sampled numbers, or null when this row had no stats this poll (a
   * dormant tab, or a process born since the last sample). */
  stats: ResourceStatsView | null
}

// Joins `stats` onto the live spine; empty `stats` renders rows with null stats.
export function taskManagerRows(
  sessions: readonly SessionView[],
  stats: readonly ResourceStatsView[],
  projects: readonly ProjectView[],
  terminals: readonly TerminalView[],
): TaskRow[] {
  const terminalGroups = groupTerminalsByOwnerKey(terminals)
  const byId = new Map<string, ResourceStatsView>()
  for (const s of stats) {
    if (s.id !== null) byId.set(s.id, s)
  }

  const rows: TaskRow[] = []

  const labels = new Map(sessions.map((s) => [s.id, sessionLabel(s)] as const))
  const projectNames = new Map(projects.map((p) => [p.id, p.name] as const))

  // Exhaustive match over `terminal.owner` rather than nullable getters so
  // a new owner kind is a compile error instead of a row with null ids.
  const terminalRow = (
    terminal: TerminalView,
    group: readonly TerminalView[],
  ): TaskRow => {
    const owner = matchWireOwner<{
      detail: string | null
      sessionId: string | null
      projectId: string | null
    }>(terminal.owner, {
      session: (o) => ({
        detail: labels.get(o.session_id) ?? null,
        sessionId: o.session_id,
        projectId: null,
      }),
      project: (o) => ({
        detail: projectNames.get(o.project_id) ?? null,
        sessionId: null,
        projectId: o.project_id,
      }),
      standalone: (o) => ({
        detail: o.cwd_label,
        sessionId: null,
        projectId: null,
      }),
    })
    const title = terminalTitle(terminal, group)
    return {
      key: `term:${terminal.id}`,
      kind: "terminal",
      name: title,
      detail: owner.detail,
      nested: false,
      stoppable: true,
      stopLabel: `Force stop ${title}`,
      sessionId: owner.sessionId,
      projectId: owner.projectId,
      targetId: terminal.id,
      stats: byId.get(terminal.id) ?? null,
    }
  }

  // Emits each owner's terminals once so the final sweep only catches unvisited owners.
  const emitted = new Set<string>()
  const emitTerminalGroup = (key: string) => {
    const group = terminalGroups.get(key)
    if (!group || emitted.has(key)) return
    emitted.add(key)
    for (const terminal of group) rows.push(terminalRow(terminal, group))
  }

  const dux = stats.find((s) => s.kind === "dux") ?? null
  rows.push({
    key: "dux",
    kind: "dux",
    name: "dux",
    detail: null,
    nested: false,
    stoppable: false,
    stopLabel: "dux",
    sessionId: null,
    projectId: null,
    targetId: null,
    stats: dux,
  })

  for (const session of sessions) {
    rows.push(...agentTabRows(session, byId))

    // Session terminals stay live after detach, so they emit regardless of session status.
    emitTerminalGroup(ownerKey({ kind: "session", session_id: session.id }))
  }

  for (const project of projects) {
    emitTerminalGroup(ownerKey({ kind: "project", project_id: project.id }))
  }

  // Standalone terminals have no owner section, so they emit after project terminals.
  emitTerminalGroup(ownerKey({ kind: "standalone", cwd_label: "" }))

  // Emit any terminal whose owner was not walked so terminal row count
  // always matches the "Force stop everything" count.
  for (const key of terminalGroups.keys()) emitTerminalGroup(key)

  const total = stats.find((s) => s.kind === "total") ?? null
  rows.push({
    key: "total",
    kind: "total",
    name: "TOTAL",
    detail: null,
    nested: false,
    stoppable: false,
    stopLabel: "TOTAL",
    sessionId: null,
    projectId: null,
    targetId: null,
    stats: total,
  })

  return rows
}

// Emits active agent tabs (slot tab first, then live extra tabs by `order`);
// excludes inactive agents and dormant extra tabs (terminals emit in the caller).
export function agentTabRows(
  session: SessionView,
  byId: ReadonlyMap<string, ResourceStatsView>,
): TaskRow[] {
  if (session.status !== "active") return []
  const label = sessionLabel(session)
  // `sort_order` is append-only, so `order` is a stable sort key.
  const tabs = [...session.tabs].sort((a, b) => {
    if (isFirstTab(session, a.id)) return -1
    if (isFirstTab(session, b.id)) return 1
    return a.order - b.order
  })

  // The strip's own names, so two same-provider tabs never share a Stop label.
  const names = tabLabels(session.tabs, session.closing_tabs)
  const stripLabels = new Map(session.tabs.map((tab, i) => [tab.id, names[i]] as const))

  return tabs.flatMap((tab) => {
    const isSlot = isFirstTab(session, tab.id)
    if (!isSlot && !tab.has_live_process) return []
    const tabName = stripLabels.get(tab.id) ?? tab.provider
    return {
      key: `tab:${tab.id}`,
      kind: "agent" as const,
      name: isSlot ? label : tabName,
      detail: isSlot ? tab.provider : null,
      nested: !isSlot,
      stoppable: true,
      stopLabel: isSlot ? `Force stop ${label}` : `Force stop ${tabName} tab in ${label}`,
      sessionId: session.id,
      projectId: null,
      targetId: tab.id,
      stats: byId.get(tab.id) ?? null,
    }
  })
}

// Whether the Task Manager has anything to stop. The dux and TOTAL rows always
// render, so "nothing is running" means no agents and no terminals.
export function nothingRunning(rows: readonly TaskRow[]): boolean {
  return !rows.some((r) => r.stoppable)
}

// Footer totals line read from the TOTAL row's server-computed aggregate;
// returns `null` when nothing is running.
export function taskManagerSummary(rows: readonly TaskRow[]): string | null {
  const runningCount = rows.filter((r) => r.stoppable).length
  if (runningCount === 0) return null

  const parts = [`${runningCount} running`]

  const total = rows.find((r) => r.kind === "total")?.stats ?? null
  if (total) {
    parts.push(formatCount(total.process_count, "process", "processes"))
    parts.push(`${formatCpu(total.cpu_percent)} CPU`)
    parts.push(formatBytes(total.rss_bytes))
  }

  return parts.join(" · ")
}
