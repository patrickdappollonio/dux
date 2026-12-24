// Decorates terminals with row display metadata; row ordering lives in `lib/flatList.ts`.

import { assertNever } from "@/lib/assertNever"
import type { StateWord } from "@/lib/flatList"
import {
  ownerKey,
  ownerRefFromWire,
  type TerminalOwnerRef,
} from "@/lib/terminalOwner"
import type { ClosingTerminalView, ProjectView, SessionView, TerminalView } from "@/lib/types"
import { sessionLabel, workspaceProjectId } from "@/lib/agentWorkspace"
import { epoch } from "@/lib/sortSessions"

// `siblings` holds all terminals sharing this owner for title disambiguation.
export interface FlatTerminal {
  terminal: TerminalView
  owner: TerminalOwnerRef
  ownerLabel: string
  projectName: string
  siblings: readonly TerminalView[]
  /** Every tab of the row is closing (`closingListRows`): the row opens no
   * socket and is acted on only from its menu. */
  closing: boolean
  /** How many tabs the row's strip draws, its closing ones included. */
  drawnTabs: number
}

// Preserves input order; unresolved session or project ids fall back to the raw id rather than dropping the row.
// `closing` is the workspace's closing terminals: an entry named by one is a closing row.
export function assembleFlatTerminals(
  terminals: readonly TerminalView[],
  sessions: readonly SessionView[],
  projects: readonly ProjectView[],
  projectName: (id: string) => string,
  closing: readonly ClosingTerminalView[] = [],
): FlatTerminal[] {
  const closingIds = new Set(closing.map((c) => c.id))
  const closingInRow = (rowId: string) => closing.filter((c) => c.row?.id === rowId).length
  const sessionsById = new Map(sessions.map((s) => [s.id, s]))
  const projectsById = new Map(projects.map((p) => [p.id, p]))
  // Key by owner kind and id so colliding session and project ids do not merge.
  const byOwner = new Map<string, TerminalView[]>()
  for (const terminal of terminals) {
    const key = ownerKey(terminal.owner)
    const group = byOwner.get(key)
    if (group) group.push(terminal)
    else byOwner.set(key, [terminal])
  }

  const out: FlatTerminal[] = []
  for (const terminal of terminals) {
    const wire = terminal.owner
    const siblings = byOwner.get(ownerKey(wire)) ?? [terminal]
    let ownerLabel: string
    let proj: string
    switch (wire.kind) {
      case "session": {
        const session = sessionsById.get(wire.session_id)
        if (session) {
          const projectId = workspaceProjectId(session.workspace)
          proj = projectId ? projectName(projectId) : ""
          const label = sessionLabel(session)
          ownerLabel = proj ? `${label}@${proj}` : label
        } else {
          proj = ""
          ownerLabel = wire.session_id
        }
        break
      }
      case "project": {
        proj = projectsById.has(wire.project_id)
          ? projectName(wire.project_id)
          : wire.project_id
        ownerLabel = proj
        break
      }
      case "standalone": {
        // Stored in `ownerLabel` so sidebar search matches the server-shortened working directory.
        proj = ""
        ownerLabel = wire.cwd_label
        break
      }
      default:
        return assertNever(wire)
    }
    const row = terminal.row
    out.push({
      terminal,
      owner: ownerRefFromWire(wire),
      ownerLabel,
      projectName: proj,
      siblings,
      closing: closingIds.has(terminal.id),
      drawnTabs: row === undefined ? 1 : row.tab_count + closingInRow(row.id),
    })
  }
  return out
}

export function foldTerminalRows(terminals: readonly TerminalView[]): TerminalView[] {
  const tabsByRow = new Map<string, TerminalView[]>()
  for (const terminal of terminals) {
    if (terminal.row === undefined) continue
    const tabs = tabsByRow.get(terminal.row.id)
    if (tabs) tabs.push(terminal)
    else tabsByRow.set(terminal.row.id, [terminal])
  }
  const out: TerminalView[] = []
  for (const terminal of terminals) {
    const tabs = terminal.row === undefined ? undefined : tabsByRow.get(terminal.row.id)
    if (tabs === undefined) {
      out.push(terminal)
      continue
    }
    if (tabs[0] !== terminal) continue
    const named = tabs.reduce((a, b) => ((b.row?.tab_index ?? 0) < (a.row?.tab_index ?? 0) ? b : a))
    out.push({
      ...named,
      working: tabs.some((t) => t.working),
      typing: tabs.some((t) => t.typing),
      updated_at: tabs.reduce(
        (latest, t) => (epoch(t.updated_at) > epoch(latest) ? t.updated_at : latest),
        named.updated_at,
      ),
    })
  }
  return out
}

// Mirrors `dux_core::row_state::terminal_row_state` precedence; `closing` is a
// row whose every tab is closing.
export function terminalStateWord(terminal: TerminalView, closing = false): StateWord {
  if (closing) return CLOSING_WORD
  if (terminal.typing) return { label: "Typing", className: "text-dux-typing" }
  if (terminal.working) return { label: "Running", className: "text-dux-working" }
  return { label: "Idle", className: "text-muted-foreground" }
}

/** The state word of a terminal row, tab or agent tab a person closed whose
 * program has not exited yet: the detached colour, on an ongoing state. */
export const CLOSING_WORD: StateWord = { label: "Closing", className: "text-dux-detached" }
