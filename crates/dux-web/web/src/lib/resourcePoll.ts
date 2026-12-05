// Task Manager polling cadence and visibility rules; each poll walks the
// server process table, so closed dialogs and hidden tabs do not poll.

/** Poll interval in ms; matches `CACHE_TTL` in `crates/dux-web/src/resource_routes.rs`
 * (faster polling only re-fetches the same cached sample). */
export const RESOURCE_POLL_INTERVAL_MS = 1000

export interface PollContext {
  open: boolean
  hidden: boolean
}

export function shouldPoll(ctx: PollContext): boolean {
  return ctx.open && !ctx.hidden
}

export function nextPollDelay(
  intervalMs: number,
  elapsedMs: number,
): number {
  return Math.max(0, intervalMs - elapsedMs)
}

/** How long the poll may go without a successful sample before the numbers are flagged as
 * stalled. A small multiple of the interval, so one slow request does not flash it. */
export const STALE_STATS_THRESHOLD_MS = RESOURCE_POLL_INTERVAL_MS * 4

// Whether the last successful sample is too old to present as fresh. A `null`
// `lastSuccessAt` is never stale: nothing has landed yet, just the initial dashes.
export function statsAreStale(
  now: number,
  lastSuccessAt: number | null,
  thresholdMs: number = STALE_STATS_THRESHOLD_MS,
): boolean {
  if (lastSuccessAt === null) return false
  return now - lastSuccessAt > thresholdMs
}

// The header's "updating every Ns" pill, derived from the poll constant rather than typed,
// so the copy cannot drift from the actual cadence.
export function pollIntervalLabel(intervalMs: number): string {
  const seconds = intervalMs / 1000
  const formatted = Number.isInteger(seconds) ? String(seconds) : seconds.toFixed(1)
  return `every ${formatted}s`
}
