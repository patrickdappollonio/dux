// Explorer width is persisted in pixels (the library's Layout is percentages, which
// diverge between modal and standalone shells); all size props spell out their unit.

export const EDITOR_LAYOUT_ID = "dux-editor-layout"
export const EXPLORER_PANEL_ID = "editor-explorer"
export const EDITOR_CONTENT_PANEL_ID = "editor-content"

// Distinct from react-resizable-panels' own `react-resizable-panels:` storage namespace.
export const EXPLORER_LAYOUT_KEY = "dux-editor-explorer"

// Reads the library's percentage Layout; a missing entry defaults to expanded.
export function isExplorerCollapsed(
  layout: { [id: string]: number } | undefined,
): boolean {
  if (!layout) return false
  const size = layout[EXPLORER_PANEL_ID]
  // Assumes the default collapsedSize of 0% (`< 1` absorbs float slop).
  return typeof size === "number" && size < 1
}

export const EXPLORER_DEFAULT_SIZE_PX = 280

// Below ~200px nested paths collapse to ellipsis and row actions crowd the name.
export const EXPLORER_MIN_SIZE_PX = 200

// Percentage: react-resizable-panels requires at least one relative-sized panel,
// and this also caps the phone expand width.
export const EDITOR_CONTENT_MIN_SIZE = 30

export const EXPLORER_DEFAULT_SIZE_PROP = `${EXPLORER_DEFAULT_SIZE_PX}px`
export const EXPLORER_MIN_SIZE_PROP = `${EXPLORER_MIN_SIZE_PX}px`
export const EDITOR_CONTENT_MIN_SIZE_PROP = `${EDITOR_CONTENT_MIN_SIZE}%`

// Persisted independently so collapsing and reopening restores the prior expanded width.
export interface StoredExplorerLayout {
  px: number
  collapsed: boolean
}

// Discards non-pixel legacy layouts: a stored percentage cannot convert without its shell width.
export function parseExplorerLayout(
  raw: string | null | undefined,
): StoredExplorerLayout | null {
  if (!raw) return null
  let parsed: unknown
  try {
    parsed = JSON.parse(raw)
  } catch {
    return null
  }
  if (typeof parsed !== "object" || parsed === null) return null
  const { px, collapsed } = parsed as { px?: unknown; collapsed?: unknown }
  if (typeof px !== "number" || !Number.isFinite(px) || px <= 0) return null
  if (typeof collapsed !== "boolean") return null
  return { px, collapsed }
}

export function serializeExplorerLayout(state: StoredExplorerLayout): string {
  return JSON.stringify({ px: state.px, collapsed: state.collapsed })
}

// Falls back to the default for sub-minimum stored widths, which cannot come from a drag.
export function explorerMountSize(
  stored: StoredExplorerLayout | null,
): string {
  if (stored === null || stored.px < EXPLORER_MIN_SIZE_PX) {
    return EXPLORER_DEFAULT_SIZE_PROP
  }
  return `${stored.px}px`
}

// Mount-time layout override for starting collapsed (avoids an expanded flash);
// returning undefined otherwise lets the panel's pixel defaultSize decide.
export function editorMountLayout(
  startCollapsed: boolean,
): { [id: string]: number } | undefined {
  if (!startCollapsed) return undefined
  return { [EXPLORER_PANEL_ID]: 0, [EDITOR_CONTENT_PANEL_ID]: 100 }
}

// Ignores sub-minimum widths (0 is reported while collapsed and in jsdom).
export function nextExpandedExplorerPx(
  reported: number | null | undefined,
  prev: number | null,
): number | null {
  if (typeof reported !== "number" || !Number.isFinite(reported)) return prev
  const px = Math.round(reported)
  if (px < EXPLORER_MIN_SIZE_PX) return prev
  return px
}

// Returns null on phone so phone-layout widths do not overwrite the computer's stored layout.
export function explorerLayoutAfterReport(
  phone: boolean,
  collapsed: boolean,
  reportedPx: number | null | undefined,
  lastExpandedPx: number | null,
): { px: number | null; collapsed: boolean } | null {
  if (phone) return null
  return { px: nextExpandedExplorerPx(reportedPx, lastExpandedPx), collapsed }
}

// Target for panel.resize() (panel.expand() falls back to minSize when cold).
// Falls back to a percentage on mobile when the remembered pixel width crowds the content pane.
export function explorerExpandTarget(
  lastExpandedPx: number | null,
  mobile = false,
  groupPx = 0,
): string {
  const px = lastExpandedPx ?? EXPLORER_DEFAULT_SIZE_PX
  const widest = (groupPx * (100 - EDITOR_CONTENT_MIN_SIZE)) / 100
  if (mobile && px > widest) return `${100 - EDITOR_CONTENT_MIN_SIZE}%`
  return `${px}px`
}
