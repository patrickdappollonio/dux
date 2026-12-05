// Ref-counted hold that defers terminal PTY refits until animated layout gestures finish,
// because per-frame xterm resizes reset scrolling regions and corrupt active repaints.

export interface LayoutGestureHolder {
  hold: () => void
  release: () => void
}

const holders = new Set<LayoutGestureHolder>()
let depth = 0

export function registerLayoutGestureHolder(
  holder: LayoutGestureHolder,
): () => void {
  holders.add(holder)
  // Immediately hold panes that mount mid-gesture so their initial frames do not refit early.
  if (depth > 0) holder.hold()
  return () => {
    holders.delete(holder)
  }
}

export function beginLayoutGesture(): void {
  depth += 1
  if (depth !== 1) return
  for (const holder of [...holders]) holder.hold()
}

export function endLayoutGesture(): void {
  if (depth === 0) return
  depth -= 1
  if (depth !== 0) return
  for (const holder of [...holders]) holder.release()
}

export interface LayoutGestureHandle {
  /** Extends the timer without releasing the hold; no-op once the window has ended. */
  restart: (durationMs: number) => void
  cancel: () => void
}

/** Holds layout refits for `durationMs` (still holds at 0ms for reduced-motion parity).
 * `onEnd` fires at most once, whether the timer expires or `cancel()` is called. */
export function holdLayoutForGesture(
  durationMs: number,
  onEnd?: () => void,
): LayoutGestureHandle {
  beginLayoutGesture()
  let ended = false
  const finish = () => {
    if (ended) return
    ended = true
    endLayoutGesture()
    onEnd?.()
  }
  let timer = setTimeout(finish, Math.max(0, durationMs))
  return {
    restart: (ms: number) => {
      if (ended) return
      clearTimeout(timer)
      timer = setTimeout(finish, Math.max(0, ms))
    },
    cancel: () => {
      clearTimeout(timer)
      finish()
    },
  }
}

/** Test-only. */
export function layoutGestureDepth(): number {
  return depth
}
