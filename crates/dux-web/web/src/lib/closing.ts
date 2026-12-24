// Where the strips and the agents list draw a closing terminal or tab among the
// open ones; it comes from the workspace's closing collections, never the live ones.

import { matchWireOwner } from "./terminalOwner"
import type {
  AgentTabView,
  ClosingTabView,
  ClosingTerminalView,
  SessionView,
  TerminalView,
} from "./types"

/** One pill or row as a strip draws it: open, or closing. */
export type Drawn<Open, Closing> =
  | { kind: "open"; item: Open }
  | { kind: "closing"; item: Closing }

/** The closing terminals of a workspace document; absent means none. */
export function closingTerminalsOf(
  spine: { closing_terminals?: readonly ClosingTerminalView[] } | null | undefined,
): readonly ClosingTerminalView[] {
  return spine?.closing_terminals ?? []
}

/** The closing tabs of an agent; absent means none. */
export function closingTabsOf(
  session: Pick<SessionView, "closing_tabs"> | null | undefined,
): readonly ClosingTabView[] {
  return session?.closing_tabs ?? []
}

export function closingTerminalOf(
  spine: { closing_terminals?: readonly ClosingTerminalView[] } | null | undefined,
  terminalId: string,
): ClosingTerminalView | undefined {
  return closingTerminalsOf(spine).find((t) => t.id === terminalId)
}

export function closingTabOf(
  session: Pick<SessionView, "closing_tabs"> | null | undefined,
  tabId: string,
): ClosingTabView | undefined {
  return closingTabsOf(session).find((t) => t.id === tabId)
}

/** Each closing one before the open one at index `before(closing)`, or last
 * when that index is past the open ones. */
function placeBefore<Open, Closing>(
  open: readonly Open[],
  closing: readonly Closing[],
  before: (closing: Closing) => number,
): Drawn<Open, Closing>[] {
  const out: Drawn<Open, Closing>[] = []
  const at = (index: number) =>
    closing.filter((c) => Math.min(before(c), open.length) === index)
  open.forEach((item, index) => {
    for (const c of at(index)) out.push({ kind: "closing", item: c })
    out.push({ kind: "open", item })
  })
  for (const c of at(open.length)) out.push({ kind: "closing", item: c })
  return out
}

/** An agent's tab strip as drawn: its open tabs in strip order with each
 * closing tab in the place it was closed from. */
export function drawnAgentTabs(
  tabs: readonly AgentTabView[],
  closing: readonly ClosingTabView[],
): Drawn<AgentTabView, ClosingTabView>[] {
  return placeBefore(tabs, closing, (c) => c.open_tabs_before)
}

/** A terminal row's strip as drawn: its open tabs in row order with each of
 * its closing tabs in the place it was closed from. */
export function drawnRowTabs(
  tabs: readonly TerminalView[],
  closing: readonly ClosingTerminalView[],
): Drawn<TerminalView, ClosingTerminalView>[] {
  return placeBefore(tabs, closing, (c) => c.row?.open_tabs_before ?? tabs.length)
}

/** The closing tabs of terminal row `rowId`, in the server's order. */
export function rowClosingTerminals(
  closing: readonly ClosingTerminalView[],
  rowId: string,
): ClosingTerminalView[] {
  return closing.filter((c) => c.row?.id === rowId)
}

/** The closing terminals of agent `sessionId`'s dock, in the server's order. */
export function dockClosingTerminals(
  closing: readonly ClosingTerminalView[],
  sessionId: string,
): ClosingTerminalView[] {
  return closing.filter((c) =>
    matchWireOwner(c.owner, {
      session: (owner) => owner.session_id === sessionId,
      project: () => false,
      standalone: () => false,
    }),
  )
}

/** The index in `open` a closing one with `sortOrder` is drawn before. */
function sortOrderPlace(open: readonly { sort_order: number }[], sortOrder: number): number {
  const at = open.findIndex((t) => t.sort_order > sortOrder)
  return at === -1 ? open.length : at
}

/** An agent's dock as drawn: its open terminals in dock order with each
 * closing one where its manual order puts it. */
export function drawnDock(
  open: readonly TerminalView[],
  closing: readonly ClosingTerminalView[],
): Drawn<TerminalView, ClosingTerminalView>[] {
  return placeBefore(open, closing, (c) => sortOrderPlace(open, c.sort_order))
}

/** One list entry per terminal row whose every tab is closing, named after its
 * first closing tab and sorted as the terminal UI sorts it: never busy, last
 * updated when it opened. */
export function closingListRows(
  closing: readonly ClosingTerminalView[],
  live: readonly TerminalView[],
): TerminalView[] {
  const liveRows = new Set(live.flatMap((t) => (t.row === undefined ? [] : [t.row.id])))
  const seen = new Set<string>()
  const out: TerminalView[] = []
  for (const c of closing) {
    const rowId = c.row?.id
    if (rowId === undefined || liveRows.has(rowId) || seen.has(rowId)) continue
    seen.add(rowId)
    out.push({
      id: c.id,
      owner: c.owner,
      label: c.label,
      has_output: false,
      working: false,
      typing: false,
      ...(c.input_owner !== undefined ? { input_owner: c.input_owner } : {}),
      ...(c.input_owner_device !== undefined ? { input_owner_device: c.input_owner_device } : {}),
      foreground_cmd: null,
      sort_order: c.sort_order,
      created_at: c.created_at,
      updated_at: c.created_at,
      list_after: c.list_after ?? null,
      // No open tab is left, so the row counts none.
      row: { id: rowId, tab_index: 0, tab_count: 0 },
    })
  }
  return out
}

/** `listed` with each of `closingRows` put where its manual order puts it,
 * which is where the list orders it from under every sort. */
export function withClosingRows(
  listed: readonly TerminalView[],
  closingRows: readonly TerminalView[],
): TerminalView[] {
  const out = listed.slice()
  for (const row of closingRows) out.splice(sortOrderPlace(out, row.sort_order), 0, row)
  return out
}

/** The strip labels of an agent's open and closing tabs, numbered by creation
 * over both, as `dux_core::agent_tabs::tab_labels` numbers one strip. */
export function stripLabels(
  open: readonly Pick<AgentTabView, "provider" | "created_at_ms">[],
  closing: readonly Pick<ClosingTabView, "provider" | "created_at_ms">[],
): { open: string[]; closing: string[] } {
  const all = [...open, ...closing]
  const labels = all.map((tab, i) => {
    const created = tab.created_at_ms ?? 0
    const older = all.filter(
      (other, j) =>
        other.provider === tab.provider &&
        ((other.created_at_ms ?? 0) < created ||
          ((other.created_at_ms ?? 0) === created && j < i)),
    ).length
    return older === 0 ? tab.provider : `${tab.provider} ${older + 1}`
  })
  return { open: labels.slice(0, open.length), closing: labels.slice(open.length) }
}
