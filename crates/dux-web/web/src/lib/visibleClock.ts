// Monotonic visible-time clock (`performance.now()`) that pauses while the tab
// is hidden so throttled or suspended pages do not falsely expire attach waits.

/** Banked visible ms plus the current visible span's start (`null` while hidden). */
export type VisibleSpan = {
  banked: number
  runningSince: number | null
}

export function freshSpan(now: number, visible: boolean): VisibleSpan {
  return { banked: 0, runningSince: visible ? now : null }
}

export function elapsedVisibleMs(span: VisibleSpan, now: number): number {
  if (span.runningSince === null) return span.banked
  return span.banked + (now - span.runningSince)
}

/** Updates the span on visibility changes; redundant same-state samples are no-ops. */
export function afterVisibilitySample(
  span: VisibleSpan,
  now: number,
  visible: boolean,
): VisibleSpan {
  if (visible) {
    if (span.runningSince !== null) return span
    return { banked: span.banked, runningSince: now }
  }
  if (span.runningSince === null) return span
  return { banked: span.banked + (now - span.runningSince), runningSince: null }
}

export type VisibleClock = {
  /** Accumulated visible ms since construction or the last `reset`. */
  elapsedMs: () => number
  /** Starts a new epoch from zero. */
  reset: () => void
  /** Detaches the visibility listener without freezing the last span's reading. */
  dispose: () => void
}

/** Tracks visible time via `document.visibilityState` (defaults to visible without `document`, like `isForeground`). */
export function createVisibleClock(): VisibleClock {
  const visible = () =>
    typeof document === "undefined" || document.visibilityState === "visible"
  let span = freshSpan(performance.now(), visible())
  const onVisibility = () => {
    span = afterVisibilitySample(span, performance.now(), visible())
  }
  if (typeof document !== "undefined") {
    document.addEventListener("visibilitychange", onVisibility)
  }
  return {
    elapsedMs: () => elapsedVisibleMs(span, performance.now()),
    reset: () => {
      span = freshSpan(performance.now(), visible())
    },
    dispose: () => {
      if (typeof document !== "undefined") {
        document.removeEventListener("visibilitychange", onVisibility)
      }
    },
  }
}
