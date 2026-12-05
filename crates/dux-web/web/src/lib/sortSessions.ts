// Agent-list sort comparators; mirrors `dux_core::flat_list::order_sessions` (`config.ui.agent_sort`).

import type { SessionView } from "./types"
import { sessionLabel } from "@/lib/agentWorkspace"

export type SortKey = "updated" | "created" | "name" | "name_desc"

function nameKey(s: SessionView): string {
  return sessionLabel(s).toLowerCase()
}

/** Parse an RFC 3339 timestamp to epoch ms; unparseable values return 0 to avoid NaN in sorts. */
export function epoch(iso: string): number {
  const ms = Date.parse(iso)
  return Number.isNaN(ms) ? 0 : ms
}

function compareName(a: SessionView, b: SessionView): number {
  return compareCodePoints(nameKey(a), nameKey(b))
}

/** Compare strings by Unicode code point (not UTF-16 code units) to match Rust's `str::cmp`. */
export function compareCodePoints(a: string, b: string): number {
  const ka = [...a]
  const kb = [...b]
  const len = Math.min(ka.length, kb.length)
  for (let i = 0; i < len; i++) {
    const ca = ka[i].codePointAt(0) ?? 0
    const cb = kb[i].codePointAt(0) ?? 0
    if (ca !== cb) return ca - cb
  }
  return ka.length - kb.length
}

/** Return session IDs stably sorted by `by`, matching the TUI order without mutating `sessions`. */
export function sortedSessionIds(
  sessions: SessionView[],
  by: SortKey,
): string[] {
  const sorted = sessions.slice()
  switch (by) {
    case "updated":
      sorted.sort((a, b) => epoch(b.updated_at) - epoch(a.updated_at))
      break
    case "created":
      sorted.sort((a, b) => epoch(b.created_at) - epoch(a.created_at))
      break
    case "name":
      sorted.sort(compareName)
      break
    case "name_desc":
      sorted.sort((a, b) => -compareName(a, b))
      break
  }
  return sorted.map((s) => s.id)
}
