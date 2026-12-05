// Shared "needs attention" pulse for the row dot (`index.css`) and favicon.
// `attentionPulse.test.ts` pins the CSS animation and keyframes to these constants.

/** One full cycle of the pulse: two quick dips, then a hold. */
export const ATTENTION_PULSE_PERIOD_MS = 2000

/** The opacity at the bottom of each dip. */
export const ATTENTION_PULSE_FLOOR = 0.25

export const ATTENTION_PULSE_KEYFRAMES: ReadonlyArray<{
  percent: number
  opacity: number
}> = [
  { percent: 0, opacity: 1 },
  { percent: 9, opacity: ATTENTION_PULSE_FLOOR },
  { percent: 18, opacity: 1 },
  { percent: 27, opacity: ATTENTION_PULSE_FLOOR },
  { percent: 36, opacity: 1 },
  { percent: 100, opacity: 1 },
]

export type AttentionFrame = "on" | "dim"

/** `rhythm` plays the two-dip cycle when timers run on time; `steady` falls back
 *  to a half-period square wave for hidden tabs throttled to ~1 Hz wakes. */
export type AttentionPulseMode = "rhythm" | "steady"

// Frame flip offsets (ms) within a rhythm period; Chrome drops favicon updates shorter
// than ~200 ms, so each step is widened to 300 ms from the row dot's 180 ms dips.
const FAVICON_RHYTHM_FLIPS_MS: readonly number[] = [90, 390, 690, 990]

const STEADY_FLIPS_MS: readonly number[] = [ATTENTION_PULSE_PERIOD_MS / 2]

/** Frame at `elapsedMs` and milliseconds until the next flip; every period starts `"on"`. */
export function attentionFrameAt(
  elapsedMs: number,
  mode: AttentionPulseMode,
): { frame: AttentionFrame; msUntilChange: number } {
  const flips = mode === "rhythm" ? FAVICON_RHYTHM_FLIPS_MS : STEADY_FLIPS_MS
  const phase =
    ((elapsedMs % ATTENTION_PULSE_PERIOD_MS) + ATTENTION_PULSE_PERIOD_MS) %
    ATTENTION_PULSE_PERIOD_MS
  let passed = 0
  while (passed < flips.length && flips[passed] <= phase) passed += 1
  const next = passed < flips.length ? flips[passed] : ATTENTION_PULSE_PERIOD_MS
  return {
    frame: passed % 2 === 0 ? "on" : "dim",
    msUntilChange: next - phase,
  }
}
