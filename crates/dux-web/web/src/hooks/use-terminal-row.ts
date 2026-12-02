import { useDux } from "@/lib/store"
import { terminalRowOf, terminalRowTabs } from "@/lib/terminals"
import type { TerminalView } from "@/lib/types"

/// The row a project or standalone terminal is a tab of, with its tabs in the
/// order on screen, or null for a terminal no row is known for (an agent's own).
export function useTerminalRow(
  terminalId: string,
): { rowId: string; tabs: TerminalView[] } | null {
  const { spine, pendingRowTabOrder } = useDux()
  const terminals = spine?.terminals ?? []
  const rowId = terminals.find((t) => t.id === terminalId)?.row?.id ?? terminalRowOf(terminalId)
  if (rowId === null) return null
  return { rowId, tabs: terminalRowTabs(terminals, rowId, pendingRowTabOrder) }
}
