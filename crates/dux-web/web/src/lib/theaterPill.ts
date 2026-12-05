// Pure geometry, gesture classification, and device-local persistence for the floating theater pill.
// Stored per device (not per pane) in `localStorage` so preferred corner follows how the user holds it.

import { MOUSE_DRAG_ACTIVATION, TOUCH_DRAG_ACTIVATION } from "./dragActivation"

/** One `localStorage` key for the whole device. */
export const THEATER_PILL_POSITION_KEY = "dux:theater-pill-position"

/** The latch behind the once-per-device "hold the grip" hint. */
export const THEATER_PILL_HINT_KEY = "dux:theater-pill-hint"

/** Default edge inset in px (matches Tailwind spacing `3.5` / 0.875rem). */
export const THEATER_PILL_MARGIN = 14

/** Grip width in px (per-axis 40px relaxation argued on the button; pinned by `TheaterPill.test.tsx`). */
export const THEATER_PILL_GRIP_W_PX = 18

/** Gap between the pill's controls in px (Tailwind `gap-0.5`). */
export const THEATER_PILL_ROW_GAP_PX = 2

/** Extra width (px) the pill adds for the grip + gap once settled; mid-flight
 * measurements of the gripless cluster add this to compute the resting box. */
export const THEATER_PILL_GRIP_SLOT_PX =
  THEATER_PILL_GRIP_W_PX + THEATER_PILL_ROW_GAP_PX

/** Class marking the collapsed grip slot during flight. */
export const PILL_GRIPLESS_CLASS = "dux-pill-gripless"

/** Arrow-key nudge step in px for moving the pill via keyboard. */
export const THEATER_PILL_NUDGE_PX = 16

/** Touch slide threshold (px) to lift the pill; no long-press hold because the
 * grip is a dedicated drag handle. */
export const THEATER_PILL_TOUCH_DISTANCE = TOUCH_DRAG_ACTIVATION.tolerance

/** Mouse pull distance (px) before a press becomes a drag. */
export const THEATER_PILL_MOUSE_DISTANCE = MOUSE_DRAG_ACTIVATION.distance

/** A point in the surface's own coordinate space: the pill's top-left corner. */
export interface PillPosition {
  x: number
  y: number
}

export interface PillSize {
  width: number
  height: number
}

function clampAxis(value: number, span: number): number {
  // Pin to origin when the surface is narrower than the pill rather than pushing past the near edge.
  if (span <= 0) return 0
  return Math.min(Math.max(value, 0), span)
}

/** Clamps `pos` so the pill stays wholly inside `surface`. */
export function clampPillPosition(
  pos: PillPosition,
  surface: PillSize,
  pill: PillSize,
): PillPosition {
  return {
    x: clampAxis(pos.x, surface.width - pill.width),
    y: clampAxis(pos.y, surface.height - pill.height),
  }
}

/** Default resting corner (bottom-right, inset by `THEATER_PILL_MARGIN`). */
export function defaultPillPosition(
  surface: PillSize,
  pill: PillSize,
): PillPosition {
  return clampPillPosition(
    {
      x: surface.width - pill.width - THEATER_PILL_MARGIN,
      y: surface.height - pill.height - THEATER_PILL_MARGIN,
    },
    surface,
    pill,
  )
}

/** Resolves the pill position (clamped stored position or default corner), or
 * `null` while the surface is unmeasured so the caller keeps its CSS default. */
export function resolvePillPosition(
  stored: PillPosition | null,
  surface: PillSize,
  pill: PillSize,
): PillPosition | null {
  if (surface.width <= 0 || surface.height <= 0) return null
  return stored
    ? clampPillPosition(stored, surface, pill)
    : defaultPillPosition(surface, pill)
}

/** Moves the pill by one arrow-key step (clamped), or returns `null` for non-arrow keys. */
export function nudgePillPosition(
  pos: PillPosition,
  key: string,
  surface: PillSize,
  pill: PillSize,
): PillPosition | null {
  const step = THEATER_PILL_NUDGE_PX
  const moved =
    key === "ArrowLeft"
      ? { x: pos.x - step, y: pos.y }
      : key === "ArrowRight"
        ? { x: pos.x + step, y: pos.y }
        : key === "ArrowUp"
          ? { x: pos.x, y: pos.y - step }
          : key === "ArrowDown"
            ? { x: pos.x, y: pos.y + step }
            : null
  return moved ? clampPillPosition(moved, surface, pill) : null
}

export type PillGestureVerdict = "pending" | "lift" | "tap"

export interface PillGestureInput {
  pointerType: string
  /** Pointer travel from press start, in pixels. */
  travel: number
  /** True once the press ended or was cancelled. */
  ended: boolean
}

/** Classifies a grip press purely by pointer-type travel slop (no hold timer). */
export function classifyPillGesture(input: PillGestureInput): PillGestureVerdict {
  if (input.ended) return "tap"
  const slop =
    input.pointerType === "touch"
      ? THEATER_PILL_TOUCH_DISTANCE
      : THEATER_PILL_MOUSE_DISTANCE
  return input.travel >= slop ? "lift" : "pending"
}

// Degrades to null when localStorage is unavailable or throws (e.g. private mode).
function storage(): Storage | null {
  try {
    return typeof localStorage === "undefined" ? null : localStorage
  } catch {
    return null
  }
}

// Upper bound rejecting corrupted or hand-edited localStorage coordinates.
const MAX_STORED_COORDINATE = 100_000

function validCoordinate(value: unknown): value is number {
  return (
    typeof value === "number" &&
    Number.isFinite(value) &&
    value >= 0 &&
    value <= MAX_STORED_COORDINATE
  )
}

/** Parses a stored JSON position, returning `null` for invalid or out-of-range
 * values so callers fall back to the default corner instead of clamping junk. */
export function parsePillPosition(raw: string | null): PillPosition | null {
  if (!raw) return null
  let parsed: unknown
  try {
    parsed = JSON.parse(raw)
  } catch {
    return null
  }
  if (typeof parsed !== "object" || parsed === null || Array.isArray(parsed)) {
    return null
  }
  const { x, y } = parsed as { x?: unknown; y?: unknown }
  if (!validCoordinate(x) || !validCoordinate(y)) return null
  return { x, y }
}

/** The device's remembered pill position, or `null` for anything unreadable. */
export function readPillPosition(): PillPosition | null {
  try {
    return parsePillPosition(storage()?.getItem(THEATER_PILL_POSITION_KEY) ?? null)
  } catch {
    return null
  }
}

/** Remember where the user put the pill. Best-effort, whole pixels. */
export function writePillPosition(pos: PillPosition): void {
  try {
    storage()?.setItem(
      THEATER_PILL_POSITION_KEY,
      JSON.stringify({ x: Math.round(pos.x), y: Math.round(pos.y) }),
    )
  } catch {
    // Ignore storage failures; the pill still moves for the life of the page.
  }
}

/** Reports whether the one-time drag hint is pending; returns `false` when
 * storage is unreadable so it does not re-fire on every theater entry. */
export function readPillHintPending(): boolean {
  try {
    const store = storage()
    if (!store) return false
    return store.getItem(THEATER_PILL_HINT_KEY) === null
  } catch {
    return false
  }
}

/** Records that the drag hint has been shown on this device. Best-effort. */
export function markPillHintShown(): void {
  try {
    storage()?.setItem(THEATER_PILL_HINT_KEY, "shown")
  } catch {
    // Unreadable storage already suppresses the hint in `readPillHintPending`.
  }
}
