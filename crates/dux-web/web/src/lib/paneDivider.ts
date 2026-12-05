// Shared grab band, chrome, keyboard actions, and storage for the sidebar and Changes dividers.
// Target minimums mirror react-resizable-panels defaults passed back in `components/ui/resizable.tsx`.

import { isInGateLayer } from "./gateLayer"

export const DIVIDER_TARGET_MIN = { coarse: 20, fine: 10 } as const

// Literal Tailwind classes because Tailwind scans source text; widths match `DIVIDER_TARGET_MIN`
// (pinned by paneDivider.test.ts) and deliberately overlap neighbors for touch usability.
export const DIVIDER_HIT_SLOP =
  "after:absolute after:inset-y-0 after:left-1/2 after:w-[10px] after:-translate-x-1/2 pointer-coarse:after:w-[20px]"

// Custom held-state attribute instead of react-resizable-panels' `data-separator`,
// which misses `pointercancel` and stays latched active after touch cancellation.
export const DIVIDER_HELD_ATTR = "data-dux-held"
export const DIVIDER_HELD_ON = "true"
export const DIVIDER_HELD_OFF = "false"

// Set on the `--sidebar-width` wrapper during drags to suppress the sidebar's
// collapse width tween so the edge tracks the pointer directly.
export const SIDEBAR_RESIZING_ATTR = "data-dux-sidebar-resizing"

// Literal class for Tailwind source scanning; applied to elements whose width the sidebar animates.
export const SIDEBAR_RESIZING_NO_TRANSITION =
  "[[data-dux-sidebar-resizing]_&]:transition-none"

// Matches the hover `bg-ring` tone so Tailwind CSS emit order cannot change the active color.
export const DIVIDER_ACTIVE_PAINT = "data-[dux-held=true]:bg-ring"

// Keeps the grab band above later-painted sibling panes so touch drags do not become pane scrolls.
export const DIVIDER_STACKING = "z-30"

// Positioning is left to each call site (flex item vs pinned edge).
// `touch-none` prevents the browser from claiming finger drags as pans (`pointercancel`).
export const DIVIDER_GRAB =
  DIVIDER_STACKING +
  // `focus-visible:` only, so pointer drags that focus the divider do not leave a ring under a lifted finger.
  " cursor-col-resize touch-none focus-visible:ring-1 focus-visible:ring-ring focus-visible:outline-hidden " +
  DIVIDER_HIT_SLOP

// Hairline divider preset; taller dividers (such as the terminal dock) use `DIVIDER_GRAB` directly.
export const DIVIDER_CHROME =
  "w-px bg-border hover:bg-ring " + DIVIDER_ACTIVE_PAINT + " " + DIVIDER_GRAB

export interface DividerBand {
  left: number
  right: number
  top: number
  bottom: number
}

export function dividerHitBand(
  rect: { left: number; right: number; top: number; bottom: number },
  minWidth: number,
): DividerBand {
  const width = rect.right - rect.left
  const grow = width < minWidth ? (minWidth - width) / 2 : 0
  return {
    left: rect.left - grow,
    right: rect.right + grow,
    top: rect.top,
    bottom: rect.bottom,
  }
}

export function withinDividerBand(
  band: DividerBand,
  x: number,
  y: number,
): boolean {
  return x >= band.left && x <= band.right && y >= band.top && y <= band.bottom
}

// Matches either the browser's hit target (handles touch-adjusted coordinates outside the band)
// or the expanded hit band for presses that landed on an adjacent pane.
export function dividerPressHits(
  el: HTMLElement | null,
  event: { target: EventTarget | null; clientX: number; clientY: number },
  minWidth: number,
): boolean {
  if (el === null) return false
  const target = event.target
  if (isInGateLayer(target)) return false
  if (target === el || (target instanceof Node && el.contains(target))) {
    return true
  }
  // Ignore presses on portalled layers (menus, dialogs) that sit outside the page tree.
  if (target instanceof Node && onAnotherLayer(el, target)) return false
  const band = dividerHitBand(el.getBoundingClientRect(), minWidth)
  return withinDividerBand(band, event.clientX, event.clientY)
}

// True when `target` and `el` sit under different direct children of `document.body`.
function onAnotherLayer(el: HTMLElement, target: Node): boolean {
  const layer = (node: Node): Node | null => {
    let n: Node = node
    while (n.parentNode !== null && n.parentNode !== document.body) n = n.parentNode
    return n.parentNode === document.body ? n : null
  }
  const theirs = layer(target)
  const mine = layer(el)
  return theirs !== null && mine !== null && theirs !== mine
}

// Matches react-resizable-panels' keyboard bindings; callers supply their own step sizes.
export type DividerKeyAction =
  | { kind: "step"; direction: -1 | 1; toEnd: boolean }
  | { kind: "toggle" }

export function dividerKeyAction(key: string): DividerKeyAction | null {
  switch (key) {
    case "ArrowLeft":
      return { kind: "step", direction: -1, toEnd: false }
    case "ArrowRight":
      return { kind: "step", direction: 1, toEnd: false }
    case "Home":
      return { kind: "step", direction: -1, toEnd: true }
    case "End":
      return { kind: "step", direction: 1, toEnd: true }
    case "Enter":
      return { kind: "toggle" }
    default:
      return null
  }
}

// Matches react-resizable-panels' engine-specific drag cursor.
export function dividerCursor(userAgent: string): string {
  return userAgent.includes("Chrome") || userAgent.includes("Firefox")
    ? "ew-resize"
    : "col-resize"
}

// Minimum pointer travel before starting a drag: absorbs finger jitter and keeps
// cancelled taps from reaching react-resizable-panels as a collapse delta.
export const DIVIDER_DRAG_THRESHOLD_PX = 3

export const DIVIDER_STORAGE_KEYS = {
  sidebarWidth: "dux:sidebar-width",
  changesPanePercent: "dux:changes-pane-percent",
  stackAgentPercent: "dux:stack-agent-percent",
} as const

// Guarded against SecurityError/QuotaExceededError in private or blocked storage.
export function readStoredText(key: string): string | null {
  try {
    return localStorage.getItem(key)
  } catch {
    return null
  }
}

export function writeStoredText(key: string, value: string): void {
  try {
    localStorage.setItem(key, value)
  } catch {
    // Storage unavailable; keep the in-memory size without failing the drag.
  }
}

export function readStoredPanePercent(
  key: string,
  fallback: number,
  min: number,
  max: number,
): number {
  const raw = readStoredText(key)
  if (raw === null) return fallback
  const parsed = Number.parseFloat(raw)
  // Fall back instead of clamping so corrupt or out-of-range values cannot collapse a pane.
  if (!Number.isFinite(parsed) || parsed < min || parsed > max) return fallback
  return parsed
}

export function writeStoredPanePercent(key: string, percent: number): void {
  writeStoredText(key, String(percent))
}
