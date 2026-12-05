// Pure font-size solver for a read-only watcher's faithful PTY grid view.
// Shrinks via font size (not CSS `scale()`) so xterm selection and hit-testing keep real cell metrics.

/** Minimum legibility floor (CSS px); grids that still overflow become pannable. */
export const VIEWER_MIN_FONT_SIZE = 7

/** Half-pixel search step (CSS px) to avoid wasting a full row of height on tall grids. */
export const VIEWER_FONT_STEP = 0.5

export type ViewerFitInput = {
  /** Container size in CSS px, with any scrollbar gutters already subtracted. */
  available: { width: number; height: number }
  /** The PTY's own grid dimensions (not this window's). */
  grid: { rows: number; cols: number }
  /** One cell's size in CSS px, measured at `referenceFontSize`. */
  cell: { width: number; height: number }
  referenceFontSize: number
  /** User's chosen terminal font size (upper bound; never scales up past it). */
  maxFontSize: number
}

export type ViewerFitResult = {
  /** Font size to apply, in CSS px. */
  fontSize: number
  /** True when the grid overflows even at the floor font size (caller enables panning). */
  overflows: boolean
  /** Rendered grid size at `fontSize` in CSS px (0 when inputs are unmeasurable). */
  width: number
  height: number
}

function positive(value: number): boolean {
  return Number.isFinite(value) && value > 0
}

/** Solves the largest half-pixel font size fitting `grid` in `available` (clamped
 * to `[VIEWER_MIN_FONT_SIZE, maxFontSize]`); returns `maxFontSize` when unmeasured. */
export function viewerFontFit(input: ViewerFitInput): ViewerFitResult {
  const { available, grid, cell, referenceFontSize, maxFontSize } = input
  const measured =
    positive(available.width) &&
    positive(available.height) &&
    positive(cell.width) &&
    positive(cell.height) &&
    positive(referenceFontSize) &&
    positive(maxFontSize) &&
    grid.rows > 0 &&
    grid.cols > 0
  if (!measured) {
    return { fontSize: maxFontSize, overflows: false, width: 0, height: 0 }
  }
  // xterm rounds cells to device pixels, so linear scaling errs slightly smaller.
  const perFontWidth = cell.width / referenceFontSize
  const perFontHeight = cell.height / referenceFontSize
  const ideal = Math.min(
    available.width / (perFontWidth * grid.cols),
    available.height / (perFontHeight * grid.rows),
  )
  const stepped =
    Math.floor(Math.min(ideal, maxFontSize) / VIEWER_FONT_STEP) *
    VIEWER_FONT_STEP
  // Clamp floor to maxFontSize so a tiny user preference is not enlarged.
  const floor = Math.min(VIEWER_MIN_FONT_SIZE, maxFontSize)
  const overflows = stepped < floor
  const fontSize = overflows ? floor : stepped
  return {
    fontSize,
    overflows,
    width: Math.ceil(perFontWidth * fontSize * grid.cols),
    height: Math.ceil(perFontHeight * fontSize * grid.rows),
  }
}
