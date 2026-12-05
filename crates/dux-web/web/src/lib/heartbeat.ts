// Single periodic PTY heartbeat on visible time (hidden pages pause both timer and deadline).
// Runs at `VIEWED_PING_INTERVAL_MS` while owner and visible, else `[server] heartbeat_seconds`; stalls trigger a plain reconnect.
import { heartbeatDeadlineMs, heartbeatPeriodMs } from "./connectionTiming"
import { createVisibleClock, type VisibleClock } from "./visibleClock"
import { VIEWED_PING_INTERVAL_MS } from "./viewedPing"

export function heartbeatIntervalMs(ctx: {
  isOwner: boolean
  visible: boolean
}): number {
  if (ctx.isOwner && ctx.visible) return VIEWED_PING_INTERVAL_MS
  return heartbeatPeriodMs()
}

export type HeartbeatDeps = {
  /** Returns true if the frame reached the wire; false starts no stall deadline. */
  send: (beat: number, viewed: boolean) => boolean
  isOwner: () => boolean
  viewed: () => boolean
  /** Called when a beat misses the deadline; must trigger a plain reconnect, not a take-over. */
  onStalled: () => void
  visible?: () => boolean
  periodMs?: (ctx: { isOwner: boolean; visible: boolean }) => number
  deadlineMs?: () => number
  clock?: VisibleClock
}

export type Heartbeat = {
  /** Idempotent. */
  start: () => void
  stop: () => void
  noteAnswer: (n: number) => void
  /** Clears any pending beat and resets the clock after a socket reopen without stopping. */
  reset: () => void
  /** Re-evaluates cadence and visibility, re-arming immediately when the period changes.
   * Called automatically on `visibilitychange` and by the pane when ownership flips. */
  resync: () => void
}

export function createHeartbeat(deps: HeartbeatDeps): Heartbeat {
  const visible =
    deps.visible ??
    (() =>
      typeof document === "undefined" || document.visibilityState === "visible")
  const period = deps.periodMs ?? heartbeatIntervalMs
  const deadline = deps.deadlineMs ?? heartbeatDeadlineMs
  // Owned clocks are recreated after `stop()` because disposal removes their visibility listener;
  // injected clocks belong to the caller and are not disposed here.
  let clock = deps.clock ?? createVisibleClock()
  let clockDisposed = false

  let timer: ReturnType<typeof setTimeout> | null = null
  let armedPeriod: number | null = null
  let running = false
  let nextBeat = 1
  // Tracks the oldest unanswered beat so consecutive misses time out at the deadline, not later.
  let pendingSince: number | null = null
  let pendingFrom: number | null = null
  // Suppresses stall deadlines while the socket is discarding frames (connecting or closed).
  let lastSendReached = true

  const currentPeriod = () =>
    period({ isOwner: deps.isOwner(), visible: visible() })

  const schedule = () => {
    if (!running) return
    if (timer !== null) return
    // Park while hidden to avoid platform-throttled wake-ups while the clock is paused.
    if (!visible()) {
      armedPeriod = null
      return
    }
    const ms = currentPeriod()
    armedPeriod = ms
    timer = setTimeout(tick, ms)
  }

  const resync = () => {
    if (!running) return
    if (timer === null) {
      schedule()
      return
    }
    if (!visible()) {
      clearTimeout(timer)
      timer = null
      armedPeriod = null
      return
    }
    if (currentPeriod() === armedPeriod) return
    clearTimeout(timer)
    timer = null
    schedule()
  }

  const onVisibilityChange = () => {
    resync()
  }

  const tick = () => {
    timer = null
    armedPeriod = null
    if (!visible()) {
      schedule()
      return
    }
    if (
      lastSendReached &&
      pendingSince !== null &&
      clock.elapsedMs() - pendingSince >= deadline()
    ) {
      pendingSince = null
      pendingFrom = null
      deps.onStalled()
      schedule()
      return
    }
    const n = nextBeat++
    const reached = deps.send(n, deps.viewed())
    if (reached) {
      if (pendingSince === null) {
        pendingSince = clock.elapsedMs()
        pendingFrom = n
      }
    } else {
      // Drop any pending beat from the dead connection; the next sent frame starts a fresh deadline.
      clearPending()
    }
    lastSendReached = reached
    schedule()
  }

  const clearPending = () => {
    pendingSince = null
    pendingFrom = null
  }

  // Check addEventListener explicitly because test harnesses may stub a partial document.
  const canListen =
    typeof document !== "undefined" &&
    typeof document.addEventListener === "function"

  return {
    start() {
      if (running) return
      running = true
      if (clockDisposed) {
        clock = createVisibleClock()
        clockDisposed = false
      }
      lastSendReached = true
      if (canListen) {
        document.addEventListener("visibilitychange", onVisibilityChange)
      }
      schedule()
    },
    stop() {
      running = false
      if (canListen) {
        document.removeEventListener("visibilitychange", onVisibilityChange)
      }
      if (timer !== null) {
        clearTimeout(timer)
        timer = null
      }
      armedPeriod = null
      clearPending()
      if (deps.clock === undefined) {
        clock.dispose()
        clockDisposed = true
      }
    },
    resync,
    noteAnswer(n) {
      // Only an echo at or past the oldest pending beat proves the current round trip.
      if (pendingFrom !== null && n >= pendingFrom) clearPending()
    },
    reset() {
      clearPending()
      clock.reset()
    },
  }
}
