// Pure rules for theater mode (memory keys, Escape exit, route eligibility).
// Uses dux's own chrome instead of the Fullscreen API, which Android clips against the keyboard.

import type { SelectedTarget } from "./store"
import { matchOwner } from "./terminalOwner"
import { terminalRowOf } from "./terminals"

/** The `localStorage` key prefix every row's theater memory is filed under. */
export const THEATER_STORAGE_PREFIX = "dux:theater:"

/** An agents-list row that theater memory is keyed by. */
export type TheaterRow =
  | { kind: "agent"; sessionId: string }
  | { kind: "terminal-row"; rowId: string }
  | { kind: "terminal"; terminalId: string }

export function theaterRowKey(row: TheaterRow): string {
  switch (row.kind) {
    case "agent":
      return `${THEATER_STORAGE_PREFIX}agent:${row.sessionId}`
    case "terminal-row":
      return `${THEATER_STORAGE_PREFIX}terminal-row:${row.rowId}`
    case "terminal":
      return `${THEATER_STORAGE_PREFIX}terminal:${row.terminalId}`
  }
}

/** Maps a focused target to its agents-list row so switching tabs inside an agent
 * or terminal row keeps theater state unchanged. */
export function theaterRow(target: SelectedTarget | null): TheaterRow | null {
  if (!target) return null
  if (target.kind === "agent") return { kind: "agent", sessionId: target.sessionId }
  const terminalId = target.terminalId
  const ownRow = (): TheaterRow => {
    const rowId = terminalRowOf(terminalId)
    return rowId === null ? { kind: "terminal", terminalId } : { kind: "terminal-row", rowId }
  }
  return matchOwner<TheaterRow>(target.owner, {
    session: ({ sessionId }) => ({ kind: "agent", sessionId }),
    project: ownRow,
    standalone: ownRow,
  })
}

export function theaterMemoryKey(target: SelectedTarget | null): string | null {
  const row = theaterRow(target)
  return row === null ? null : theaterRowKey(row)
}

// Degrades to null when localStorage is unavailable or throws (e.g. private mode).
function storage(): Storage | null {
  try {
    return typeof localStorage === "undefined" ? null : localStorage
  } catch {
    return null
  }
}

/** Was this row last left in theater? Anything unreadable reads as "no". */
export function readTheaterMemory(key: string | null): boolean {
  if (!key) return false
  try {
    return storage()?.getItem(key) === "on"
  } catch {
    return false
  }
}

/** Remember (or forget) that this row is in theater. Best-effort. */
export function writeTheaterMemory(key: string | null, on: boolean): void {
  if (!key) return
  try {
    const store = storage()
    if (!store) return
    if (on) store.setItem(key, "on")
    else store.removeItem(key)
  } catch {
    // Ignore storage failures; live theater state still works for the page session.
  }
}

/** Clears a row's stored theater preference (called on ownership loss). */
export function clearTheaterMemory(key: string | null): void {
  writeTheaterMemory(key, false)
}

/** Reports whether a route has a focused PTY pane that can carry `?view=theater`. */
export function theaterSerializable(route: {
  target: unknown | null
  changes: boolean
  editor: unknown | null
  standalone: boolean
}): boolean {
  return (
    route.target !== null &&
    !route.changes &&
    route.editor === null &&
    !route.standalone
  )
}

/** The slice of a keyboard event the Escape rule reads, plus its context. */
export interface TheaterEscEvent {
  type: string
  key: string
  ctrlKey: boolean
  shiftKey: boolean
  altKey: boolean
  metaKey: boolean
  isComposing: boolean
  keyCode: number
  /** True when focus is in an input, textarea, select, contenteditable, or xterm helper. */
  inTypingSurface: boolean
  /** True when an overlay has already handled this Escape. */
  defaultPrevented: boolean
  theater: boolean
}

export type TheaterEscapeAction = "none" | "exit"

/** Exits theater on an unmodified Escape outside typing surfaces and overlays
 * (matching `termkeys.ts` modifier/IME guards so one press never closes both a menu and theater). */
export function theaterEscapeAction(ev: TheaterEscEvent): TheaterEscapeAction {
  if (!ev.theater) return "none"
  if (ev.type !== "keydown") return "none"
  if (ev.key !== "Escape") return "none"
  if (ev.defaultPrevented) return "none"
  if (ev.ctrlKey || ev.shiftKey || ev.altKey || ev.metaKey) return "none"
  if (ev.isComposing || ev.keyCode === 229) return "none"
  if (ev.inTypingSurface) return "none"
  return "exit"
}

/** Tracks input-ownership transitions for theater exit; ignores the initial
 * server verdict because `isOwner` is an optimistic guess before handshake. */
export interface TheaterOwnershipWatch {
  verdictSeen: boolean
  wasOwner: boolean
}

export const theaterOwnershipWatchStart: TheaterOwnershipWatch = {
  verdictSeen: false,
  wasOwner: false,
}

export function theaterOwnershipStep(
  prev: TheaterOwnershipWatch,
  next: { handshakeSeen: boolean; isOwner: boolean },
): { state: TheaterOwnershipWatch; lost: boolean } {
  if (!next.handshakeSeen) return { state: prev, lost: false }
  const state = { verdictSeen: true, wasOwner: next.isOwner }
  if (!prev.verdictSeen) return { state, lost: false }
  return { state, lost: prev.wasOwner && !next.isOwner }
}

/** Reports whether an element consumes keystrokes (including `<select>`, which
 * uses Escape to close). Accepts a minimal shape for DOM-free tests. */
export function isTypingSurfaceElement(
  el: { tagName?: string; isContentEditable?: boolean } | null | undefined,
): boolean {
  if (!el) return false
  if (el.isContentEditable === true) return true
  const tag = el.tagName
  return tag === "INPUT" || tag === "TEXTAREA" || tag === "SELECT"
}

export interface TopChromeInputs {
  theater: boolean
  /** True for a full-pane cover (take-over card, Reconnect box); excludes the transparent spinner. */
  coverOwnsPane: boolean
}

/** Hides top chrome in theater unless a full-pane cover owns the terminal
 * (covers hide the floating pill, leaving the top bar as the only exit). */
export function topChromeHidden(input: TopChromeInputs): boolean {
  return input.theater && !input.coverOwnsPane
}

/** Chrome collapse duration in ms; `theaterTransitionMs` returns 0 under reduced
 * motion so the PTY refit does not wait on a skipped transition. */
export const THEATER_TRANSITION_MS = 300

export function theaterTransitionMs(reducedMotion: boolean): number {
  return reducedMotion ? 0 : THEATER_TRANSITION_MS
}
