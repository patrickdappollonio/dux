import { closingTerminalOf, closingTerminalsOf, rowClosingTerminals } from "@/lib/closing"
import { useDux } from "@/lib/store"
import { terminalRowOf, terminalRowTabs } from "@/lib/terminals"
import type { ClosingTerminalView, TerminalView } from "@/lib/types"

/// The row a project or standalone terminal is a tab of, with its tabs in screen
/// order and its closing tabs, or null for an agent's own. A tab not yet listed
/// is last, as `unlisted`; a closing tab is never taken for one.
export function useTerminalRow(terminalId: string): {
  rowId: string
  tabs: TerminalView[]
  closing: ClosingTerminalView[]
  unlisted: string | null
} | null {
  const { spine, pendingRowTabOrder } = useDux()
  const terminals = spine?.terminals ?? []
  const closingNow = closingTerminalsOf(spine)
  const rowId =
    terminals.find((t) => t.id === terminalId)?.row?.id ??
    closingTerminalOf(spine, terminalId)?.row?.id ??
    terminalRowOf(terminalId)
  if (rowId === null) return null
  const tabs = terminalRowTabs(terminals, rowId, pendingRowTabOrder)
  const closing = rowClosingTerminals(closingNow, rowId)
  if (
    tabs.length === 0 ||
    tabs.some((t) => t.id === terminalId) ||
    closing.some((t) => t.id === terminalId)
  ) {
    return { rowId, tabs, closing, unlisted: null }
  }
  return {
    rowId,
    tabs: [...tabs, unlistedTab(terminalId, tabs[0])],
    closing,
    unlisted: terminalId,
  }
}
function unlistedTab(id: string, sibling: TerminalView): TerminalView {
  return {
    id,
    owner: sibling.owner,
    label: "Terminal",
    has_output: false,
    working: false,
    typing: false,
    foreground_cmd: null,
    sort_order: sibling.sort_order,
    created_at: "",
    updated_at: "",
    list_after: sibling.list_after,
  }
}
