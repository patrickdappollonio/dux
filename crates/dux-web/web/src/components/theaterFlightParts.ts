// Web Animations for the flying pill's grip, fillets, and theater-toggle glyph swap.
// Uses WAAPI rather than CSS keyframes so a mid-flight reversal continues from the current frame.

import type { FlightPhase } from "@/lib/theaterFlight"

export type PartStage = Extract<FlightPhase, "detaching" | "returning" | "attaching">

type Part = "grip" | "fillets"

export type FlightParts = Map<Part, Animation[]>

const GLYPH_OUT: Keyframe[] = [
  { opacity: 1, transform: "none" },
  { opacity: 0, transform: "rotate(90deg) scale(0.6)" },
]
const GLYPH_IN: Keyframe[] = [
  { opacity: 0, transform: "rotate(-90deg) scale(0.6)" },
  { opacity: 1, transform: "none" },
]
// No fill: each glyph ends on its resting stylesheet value so finished swaps
// hand back to CSS without snapping.
const GLYPH_TIMING: KeyframeAnimationOptions = {
  duration: 180,
  easing: "ease",
}
const FILLETS_OUT: Keyframe[] = [
  { opacity: 1, transform: "none" },
  { opacity: 0, transform: "scale(0.25)" },
]
const FILLETS_IN: Keyframe[] = [
  { opacity: 0, transform: "scale(0.25)" },
  { opacity: 1, transform: "none" },
]
export const FILLET_FADE_MS = 180
const FILLET_TIMING: KeyframeAnimationOptions = {
  duration: FILLET_FADE_MS,
  easing: "ease",
  fill: "both",
}

interface PartAnimation {
  part: Part
  selector: string
  keyframes: Keyframe[]
  timing: KeyframeAnimationOptions
}

const MAX = '.dux-ic-max'
const MIN = '.dux-ic-min'
const GRIP = '[data-testid="theater-pill-grip"]'
const FILLETS = ".dux-pill-fillet"

function stageParts(stage: PartStage): PartAnimation[] {
  switch (stage) {
    case "detaching":
      return [
        {
          part: "grip",
          selector: GRIP,
          keyframes: [{ opacity: 0 }, { opacity: 1 }],
          timing: { duration: 380, delay: 100, easing: "ease", fill: "both" },
        },
        { part: "fillets", selector: FILLETS, keyframes: FILLETS_OUT, timing: FILLET_TIMING },
      ]
    case "returning":
      return [
        {
          part: "grip",
          selector: GRIP,
          keyframes: [{ opacity: 1 }, { opacity: 0 }],
          timing: { duration: 200, easing: "ease", fill: "both" },
        },
      ]
    case "attaching":
      return [
        { part: "fillets", selector: FILLETS, keyframes: FILLETS_IN, timing: FILLET_TIMING },
      ]
  }
}

function start(box: HTMLElement, parts: FlightParts, anim: PartAnimation): void {
  const running: Animation[] = []
  for (const el of box.querySelectorAll(anim.selector)) {
    // No Web Animations (a test environment): that part simply does not move.
    if (typeof el.animate !== "function") continue
    running.push(el.animate(anim.keyframes, anim.timing))
  }
  if (running.length > 0) parts.set(anim.part, running)
}

// Cancels running animations to hand control back to resting CSS without shifting.
export function settleParts(parts: FlightParts): void {
  for (const running of parts.values()) running.forEach((a) => a.cancel())
  parts.clear()
}

// Starts a stage's part animations from frame zero. On "attaching", keeps the
// returning grip held so a reversal back to detaching can turn it around.
export function startParts(
  box: HTMLElement,
  parts: FlightParts,
  stage: PartStage,
): void {
  if (stage === "attaching") {
    // Any fade has finished by now (the return outlasts it), so nothing shows.
    parts.get("fillets")?.forEach((a) => a.cancel())
    parts.delete("fillets")
  } else {
    settleParts(parts)
  }
  for (const anim of stageParts(stage)) start(box, parts, anim)
}

// Reverses from the current frame instead of anim.reverse(), which rewinds
// a pending or already-at-end animation straight to its opposite end.
function turnAround(anim: Animation): void {
  const end = Number(anim.effect?.getComputedTiming().endTime ?? 0)
  const rate = -anim.playbackRate
  const now = anim.currentTime === null ? null : Number(anim.currentTime)
  const at = now ?? (rate < 0 ? 0 : end)
  anim.pause()
  anim.playbackRate = rate
  anim.currentTime = at
  if ((rate < 0 && at <= 0) || (rate > 0 && at >= end)) return
  anim.play()
}

// Reverses running parts on a mid-flight turn and starts missing ones for stage.
// Fillets are skipped while inAir so they finish fading instead of growing mid-flight.
export function turnParts(
  box: HTMLElement,
  parts: FlightParts,
  stage: PartStage,
  inAir: boolean,
): void {
  for (const [part, running] of parts) {
    if (part === "fillets" && inAir) continue
    running.forEach(turnAround)
  }
  for (const anim of stageParts(stage)) {
    if (parts.has(anim.part)) continue
    if (inAir && anim.part === "fillets") continue
    start(box, parts, anim)
  }
}

// Swaps the theater toggle glyphs immediately on press, reversing if already mid-swap.
export function swapTheaterGlyphs(
  root: HTMLElement,
  swaps: Animation[],
  theater: boolean,
): Animation[] {
  const running = swaps.filter((a) => a.playState !== "finished" && a.playState !== "idle")
  if (running.length > 0) {
    running.forEach(turnAround)
    return running
  }
  const max = root.querySelector(MAX)
  const min = root.querySelector(MIN)
  if (!max || !min || typeof max.animate !== "function") return []
  const [leaving, arriving] = theater ? [max, min] : [min, max]
  return [
    leaving.animate(GLYPH_OUT, GLYPH_TIMING),
    arriving.animate(GLYPH_IN, GLYPH_TIMING),
  ]
}
