// Per-device, per-agent stack view state stored in `localStorage` (best-effort if storage throws).

import type { ComputerLayout, PhoneView } from "./layoutModel"

export interface StackMemory {
  layout: ComputerLayout | null
  view: PhoneView | null
  terminal: string | null
  /** The provider tab last on top of the agent's stack. */
  tab: string | null
}

const PREFIX = "dux:stack:"
const LAYOUTS: readonly ComputerLayout[] = ["agent", "split", "terminal"]
const VIEWS: readonly PhoneView[] = ["agent", "terminals"]

function key(sessionId: string): string {
  return PREFIX + sessionId
}

export function readStackMemory(sessionId: string): StackMemory {
  let raw: string | null
  try {
    raw = localStorage.getItem(key(sessionId))
  } catch {
    raw = null
  }
  const empty: StackMemory = { layout: null, view: null, terminal: null, tab: null }
  if (raw === null) return empty
  try {
    const parsed: unknown = JSON.parse(raw)
    if (typeof parsed !== "object" || parsed === null) return empty
    const { layout, view, terminal, tab } = parsed as Record<string, unknown>
    return {
      layout: LAYOUTS.find((l) => l === layout) ?? null,
      view: VIEWS.find((v) => v === view) ?? null,
      terminal: typeof terminal === "string" ? terminal : null,
      tab: typeof tab === "string" ? tab : null,
    }
  } catch {
    return empty
  }
}

export function writeStackMemory(
  sessionId: string,
  patch: Partial<StackMemory>,
): void {
  const next = { ...readStackMemory(sessionId), ...patch }
  try {
    localStorage.setItem(key(sessionId), JSON.stringify(next))
  } catch {
    // The layout still applies; it just will not survive a reload.
  }
}
