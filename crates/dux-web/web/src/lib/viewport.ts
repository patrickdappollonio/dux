/** Visual-vs-layout viewport delta (px) indicating the soft keyboard is open:
 * above iOS URL-bar collapse (~60-90px) and below the smallest keyboard (~120px). */
export const KEYBOARD_OPEN_THRESHOLD_PX = 100

export function keyboardLikelyOpen(
  viewportHeight: number,
  innerHeight: number,
): boolean {
  return innerHeight - viewportHeight > KEYBOARD_OPEN_THRESHOLD_PX
}

/** Converts accumulated vertical drag (px, positive down) to xterm `scrollLines()`
 * with natural scrolling and sub-row remainder; invalid `rowHeight` falls back to 16px. */
export function dragScrollLines(
  accumPx: number,
  rowHeight: number,
): { scrollLines: number; remainderPx: number } {
  const h = rowHeight > 0 ? rowHeight : 16
  const whole = Math.trunc(accumPx / h)
  return {
    // `whole === 0 ? 0` avoids returning a negated zero (`-0`) for sub-row drags.
    scrollLines: whole === 0 ? 0 : -whole,
    remainderPx: accumPx - whole * h,
  }
}

/** Caps a forwarded alt-screen wheel drag to ±1 notch per touchmove (preventing
 * multi-report bursts that glitch pagers) while still draining whole-row pixels. */
export function dragWheelReport(
  accumPx: number,
  rowHeight: number,
): { notch: number; remainderPx: number } {
  const { scrollLines, remainderPx } = dragScrollLines(accumPx, rowHeight)
  return { notch: Math.sign(scrollLines), remainderPx }
}
