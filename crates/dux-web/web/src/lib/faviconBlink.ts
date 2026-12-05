// Drives the favicon attention blink from a dedicated worker (hidden-tab Window
// timers are throttled to >=1s), falling back to a steady on/off blink when throttled.

import {
  attentionFrameAt,
  type AttentionFrame,
} from "./attentionPulse"

/** One pending wake at a time; `set` replaces whatever was pending. */
export interface WakeTimer {
  set(delayMs: number, fire: () => void): void
  clear(): void
  /** Release the timer for good (terminates a worker). */
  dispose(): void
  /** Whether its wakes keep their cadence in a hidden tab: true for a live
   * worker clock, false for the page's own timers. */
  keepsTimeWhenHidden(): boolean
}

export function windowWakeTimer(): WakeTimer {
  let handle: ReturnType<typeof setTimeout> | undefined
  const clear = () => {
    if (handle !== undefined) clearTimeout(handle)
    handle = undefined
  }
  return {
    set(delayMs, fire) {
      clear()
      handle = setTimeout(() => {
        handle = undefined
        fire()
      }, delayMs)
    },
    clear,
    dispose: clear,
    keepsTimeWhenHidden: () => false,
  }
}

/** A wake timer whose clock runs in a dedicated worker, or `null` when this
 * browser cannot make one. */
export function workerWakeTimer(): WakeTimer | null {
  if (typeof Worker === "undefined") return null
  let worker: Worker
  try {
    worker = new Worker(new URL("./faviconBlink.worker.ts", import.meta.url), {
      type: "module",
    })
  } catch {
    return null
  }
  // Monotonic id drops stale in-flight worker ticks after set/clear.
  let seq = 0
  let wanted: { id: number; due: number; fire: () => void } | null = null
  let disposed = false
  let fallback: WakeTimer | null = null
  worker.onmessage = (ev: MessageEvent<{ type: string; id: number }>) => {
    if (disposed || fallback || ev.data?.type !== "tick") return
    if (!wanted || ev.data.id !== wanted.id) return
    const { fire } = wanted
    wanted = null
    fire()
  }
  // Worker script load failures surface asynchronously via onerror; switch to
  // Window timers and carry any pending wake over at its original due time.
  const failOver = () => {
    if (disposed || fallback) return
    worker.terminate()
    fallback = windowWakeTimer()
    const pending = wanted
    wanted = null
    if (pending) fallback.set(Math.max(0, pending.due - Date.now()), pending.fire)
  }
  worker.onerror = failOver
  worker.onmessageerror = failOver
  return {
    set(delayMs, fire) {
      if (disposed) return
      if (fallback) {
        fallback.set(delayMs, fire)
        return
      }
      seq += 1
      wanted = { id: seq, due: Date.now() + delayMs, fire }
      worker.postMessage({ type: "set", id: seq, delay: delayMs })
    },
    clear() {
      if (disposed) return
      if (fallback) {
        fallback.clear()
        return
      }
      wanted = null
      worker.postMessage({ type: "clear" })
    },
    dispose() {
      if (disposed) return
      disposed = true
      wanted = null
      if (fallback) fallback.dispose()
      else worker.terminate()
    },
    keepsTimeWhenHidden: () => fallback === null,
  }
}

export function createWakeTimer(): WakeTimer {
  return workerWakeTimer() ?? windowWakeTimer()
}

export interface AttentionBlink {
  /** Re-read `hidden` and reschedule from the current moment. */
  resync(): void
  /** Stop for good and dispose the timer. No frame is shown after this. */
  stop(): void
}

/** Start blinking on the shared wall-clock schedule, showing `on` immediately;
 * late wakes jump to the current frame instead of replaying missed ones. */
export function startAttentionBlink(opts: {
  timer: WakeTimer
  show: (frame: AttentionFrame) => void
  hidden: () => boolean
  now?: () => number
}): AttentionBlink {
  const now = opts.now ?? (() => Date.now())
  const started = now()
  let last: AttentionFrame | null = null
  let stopped = false

  const tick = () => {
    if (stopped) return
    const throttled = opts.hidden() && !opts.timer.keepsTimeWhenHidden()
    const { frame, msUntilChange } = attentionFrameAt(
      now() - started,
      throttled ? "steady" : "rhythm",
    )
    if (frame !== last) {
      last = frame
      opts.show(frame)
    }
    opts.timer.set(msUntilChange, tick)
  }
  tick()

  return {
    resync() {
      if (stopped) return
      opts.timer.clear()
      tick()
    },
    stop() {
      if (stopped) return
      stopped = true
      opts.timer.dispose()
    },
  }
}
