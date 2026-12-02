import { useDux } from "@/lib/store"
import { terminalRowOf, terminalRowTabs } from "@/lib/terminals"
import type { TerminalView } from "@/lib/types"

/// The row a project or standalone terminal is a tab of, with its tabs in screen
/// order, or null for an agent's own. A tab not yet listed is last, as `unlisted`.
export function useTerminalRow(
  terminalId: string,
): { rowId: string; tabs: TerminalView[]; unlisted: string | null } | null {
  const { spine, pendingRowTabOrder } = useDux()
  const terminals = spine?.terminals ?? []
  const rowId = terminals.find((t) => t.id === terminalId)?.row?.id ?? terminalRowOf(terminalId)
  if (rowId === null) return null
  const tabs = terminalRowTabs(terminals, rowId, pendingRowTabOrder)
  if (tabs.length === 0 || tabs.some((t) => t.id === terminalId)) {
    return { rowId, tabs, unlisted: null }
  }
  return { rowId, tabs: [...tabs, unlistedTab(terminalId, tabs[0])], unlisted: terminalId }
}

// What a tab the workspace does not list yet looks like until it does, owned
// like the row's other tabs.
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
