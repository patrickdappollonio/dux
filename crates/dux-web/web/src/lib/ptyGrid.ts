// Server PTY bounds mirrored from `dux_core::pty` (pinned by `ptyGrid.test.ts`).
// The server silently drops out-of-bounds resizes, which would waste an armed take-over.
export const PTY_MIN_ROWS = 1
export const PTY_MIN_COLS = 2
export const PTY_MAX_ROWS = 1024
export const PTY_MAX_COLS = 2048

export function ptyGridInBounds(rows: number, cols: number): boolean {
  return (
    Number.isInteger(rows) &&
    Number.isInteger(cols) &&
    rows >= PTY_MIN_ROWS &&
    rows <= PTY_MAX_ROWS &&
    cols >= PTY_MIN_COLS &&
    cols <= PTY_MAX_COLS
  )
}
