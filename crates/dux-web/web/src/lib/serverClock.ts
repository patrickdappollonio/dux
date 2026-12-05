// Tracks the server's monotonic run clock against local `performance.now()`
// so verdict ages advance locally without comparing wall clocks.

interface Reading {
  /** Server run clock, in seconds, when the document was sent. */
  server: number
  /** Local `performance.now()` (ms) when the document arrived. */
  receivedAt: number
}

let reading: Reading | null = null

export function noteServerClock(seconds: unknown): void {
  if (typeof seconds !== "number" || !Number.isFinite(seconds)) return
  reading = { server: seconds, receivedAt: performance.now() }
}

/** Seconds elapsed since `endedAt`, or `null` before any reading. */
export function runClockAgeSeconds(endedAt: number): number | null {
  if (reading === null) return null
  return reading.server - endedAt + (performance.now() - reading.receivedAt) / 1000
}

export function resetServerClockForTests(): void {
  reading = null
}
