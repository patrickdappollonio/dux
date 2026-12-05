export const MIN_SIDEBAR_PX = 14 * 16
export const MAX_SIDEBAR_PX = 28 * 16
// Releasing below this collapses to the icon rail (readability floor for list rows).
export const AUTO_COLLAPSE_SIDEBAR_PX = 15 * 16

export const DEFAULT_SIDEBAR_WIDTH = "18rem"
export const DEFAULT_SIDEBAR_PX = 18 * 16

// Fixed 1rem arrow-key step; a percentage of window width would collapse the sidebar in one press.
export const SIDEBAR_KEY_STEP_PX = 16

// Accepts `<n>px` and falls back to default because hand-edited localStorage entries reach this.
export function sidebarWidthToPx(width: string): number {
  const match = /^\s*(-?[\d.]+)\s*(rem|px)?\s*$/.exec(width)
  if (!match) return DEFAULT_SIDEBAR_PX
  const value = Number.parseFloat(match[1])
  if (!Number.isFinite(value)) return DEFAULT_SIDEBAR_PX
  return match[2] === "px" ? value : value * 16
}

export function sidebarResizeRelease(px: number): {
  widthRem: string
  collapse: boolean
} {
  const clamped = Math.min(Math.max(px, MIN_SIDEBAR_PX), MAX_SIDEBAR_PX)
  return {
    widthRem: `${clamped / 16}rem`,
    collapse: clamped < AUTO_COLLAPSE_SIDEBAR_PX,
  }
}
