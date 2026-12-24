import * as React from "react"

import { hasMoreAbove, hasMoreBelow } from "@/hooks/use-scroll-edges"
import type { SelectedTarget } from "@/lib/store"
import { terminalRowOf } from "@/lib/terminals"

const SIDEBAR_ROW_ATTR = "data-sidebar-row"

export function agentRowKey(sessionId: string): string {
  return `agent:${sessionId}`
}

export function terminalRowKey(terminal: { id: string; row?: { id: string } }): string {
  return terminal.row === undefined ? `terminal:${terminal.id}` : `terminal-row:${terminal.row.id}`
}

/** Row key for `target` (shared across tabs of an agent or terminal row), or null;
 * `terminals` may hold closing ones, whose card a selection shows. */
export function selectedRowKey(
  target: SelectedTarget | null,
  terminals: readonly { id: string; row?: { id: string } }[],
): string | null {
  if (target === null) return null
  if (target.kind === "agent") return agentRowKey(target.sessionId)
  const terminal = terminals.find((t) => t.id === target.terminalId)
  if (terminal !== undefined) return terminalRowKey(terminal)
  // Newly added tabs can be selected before terminals lists them; fall back to the row map.
  const rowId = terminalRowOf(target.terminalId)
  return rowId === null ? `terminal:${target.terminalId}` : `terminal-row:${rowId}`
}

function isLaidOut(rect: DOMRect): boolean {
  return rect.width > 0 || rect.height > 0
}

function paddingPx(value: string): number {
  const px = Number.parseFloat(value)
  return Number.isFinite(px) ? px : 0
}

// Visible bounds excluding active ScrollList edge fades, which are encoded in
// scroll-padding so scrollIntoView lands clear of them.
function clearBox(container: HTMLElement): { top: number; bottom: number } {
  const box = container.getBoundingClientRect()
  const style = getComputedStyle(container)
  return {
    top:
      box.top +
      (hasMoreAbove(container) ? paddingPx(style.scrollPaddingTop) : 0),
    bottom:
      box.bottom -
      (hasMoreBelow(container) ? paddingPx(style.scrollPaddingBottom) : 0),
  }
}

// True once the row has been dealt with: scrolled to, or found already in view.
function reveal(container: HTMLElement, rowKey: string): boolean {
  const row = [...container.querySelectorAll(`[${SIDEBAR_ROW_ATTR}]`)].find(
    (el) => el.getAttribute(SIDEBAR_ROW_ATTR) === rowKey,
  )
  if (row === undefined) return false
  const rowRect = row.getBoundingClientRect()
  if (!isLaidOut(rowRect)) return false
  const box = clearBox(container)
  if (rowRect.top >= box.top && rowRect.bottom <= box.bottom) return true
  row.scrollIntoView({ block: "nearest" })
  return true
}

/** Scrolls the row matching `rowKey` into view once per change; waits if not
 * yet rendered or laid out, cancelling if the user scrolls first.
 * @returns Callback ref for the scroll container (rows carry `data-sidebar-row`).
 */
export function useRevealSelectedRow(
  rowKey: string | null,
): (node: HTMLElement | null) => void {
  const [container, setContainer] = React.useState<HTMLElement | null>(null)
  const retryWaiting = React.useRef<(() => void) | null>(null)

  React.useLayoutEffect(() => {
    retryWaiting.current = null
    if (rowKey === null || container === null) return
    const list = container
    const key = rowKey
    if (reveal(list, key)) return

    let waiting = true
    function stop() {
      if (!waiting) return
      waiting = false
      retryWaiting.current = null
      mutations.disconnect()
      resize?.disconnect()
      list.removeEventListener("scroll", stop)
    }
    function retry() {
      if (reveal(list, key)) stop()
    }
    // Catches rows inserted without this component re-rendering (e.g. a collapsed group opening).
    const mutations = new MutationObserver(retry)
    mutations.observe(list, { childList: true, subtree: true })
    // The list going from hidden to shown changes its size and nothing else.
    const resize =
      typeof ResizeObserver === "function" ? new ResizeObserver(retry) : null
    resize?.observe(list)
    // Safe to treat any scroll while waiting as user-initiated and cancel the wait.
    list.addEventListener("scroll", stop, { passive: true })
    retryWaiting.current = retry
    return stop
  }, [container, rowKey])

  // Reveals a newly rendered row in the same commit instead of waiting for MutationObserver.
  React.useLayoutEffect(() => {
    retryWaiting.current?.()
  })

  return setContainer
}
