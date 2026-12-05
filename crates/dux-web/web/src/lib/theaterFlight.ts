// State machine, timing, FLIP geometry, and shadow fading for phone theater transitions.

/** Transition phases for the phone flap-to-pill flight (`docked` and `floating` are resting states). */
export type FlightPhase =
  | "docked"
  | "collapsing"
  | "detaching"
  | "floating"
  | "expanding"
  | "returning"
  | "attaching"

export const FLIGHT_TRAVEL_MS = 320

/// How long the travel stage is HELD, which is the travel plus a frame of
/// slack so the transition has landed before the next stage starts writing.
export const FLIGHT_TRAVEL_HOLD_MS = 340

/** Duration (ms) of the arrival morph from pill into docked flap shape. */
export const FLIGHT_ATTACH_MS = 200

/// The snap plus its own frame of slack.
export const FLIGHT_ATTACH_HOLD_MS = 220

/// A frame of slack past the chrome's own clock: the chrome's transition starts
/// a paint after the commit that arms the timer, so a stage handed over exactly
/// on the chrome's duration measures a dock short of where it settles, and that
/// measurement is the flight's start point.
export const FLIGHT_CHROME_SLACK_MS = 20

/** Duration (ms) of the pull-off corner/color morph within the travel stage. */
export const FLIGHT_SHAPE_MS = 200

/** Duration (ms) of an independent re-clamp ease when remaining travel is too short to join. */
export const FLIGHT_CARRY_MS = 200

/** True when enough travel remains for a re-clamp to join the active curve
 * without accelerating faster in the tail than a fresh `FLIGHT_CARRY_MS` ease. */
export function carryCanJoin(remainingMs: number): boolean {
  return remainingMs >= FLIGHT_CARRY_MS / 2
}

// Shared with the chrome collapse CSS transition so every stage runs on one curve.
const FLIGHT_EASE_POINTS = [0.2, 0, 0, 1] as const

export const FLIGHT_EASE = `cubic-bezier(${FLIGHT_EASE_POINTS.join(", ")})`

/** Evaluates `FLIGHT_EASE` at normalized time `t` in `[0, 1]`. */
export function flightEaseProgress(t: number): number {
  if (t <= 0) return 0
  if (t >= 1) return 1
  const [x1, y1, x2, y2] = FLIGHT_EASE_POINTS
  const bezier = (s: number, a: number, b: number) =>
    3 * (1 - s) * (1 - s) * s * a + 3 * (1 - s) * s * s * b + s * s * s
  // x(s) is monotonic for a timing function, so bisection always converges.
  let lo = 0
  let hi = 1
  for (let i = 0; i < 40; i++) {
    const mid = (lo + hi) / 2
    if (bezier(mid, x1, x2) < t) lo = mid
    else hi = mid
  }
  return bezier((lo + hi) / 2, y1, y2)
}

/** Bottom corner radius (px) of the docked flap, matched by the pill morph. */
export const FLIGHT_TAB_RADIUS_PX = 10

/** Starting phase for a mode change; jumps to the resting state when `chromeMs <= 0` (reduced motion). */
export function flightForMode(theater: boolean, chromeMs: number): FlightPhase {
  if (chromeMs <= 0) return theater ? "floating" : "docked"
  return theater ? "collapsing" : "expanding"
}

/** Next phase when the mode flips mid-flight: cancels an in-progress chrome
 * stage to rest, or reverses mid-air travel (`attaching` counts as in the air). */
export function flightForModeFrom(
  previous: FlightPhase,
  theater: boolean,
  chromeMs: number,
): FlightPhase {
  const abandoned = theater ? "expanding" : "collapsing"
  if (previous === abandoned) return theater ? "floating" : "docked"
  if (chromeMs > 0) {
    if (theater && (previous === "returning" || previous === "attaching")) {
      return "detaching"
    }
    if (!theater && previous === "detaching") return "returning"
  }
  return flightForMode(theater, chromeMs)
}

/** True when a transition reversed mid-air rather than leaving a resting end
 * (so callers start from the live frame and keep pull-off fillets off). */
export function flightTurnedInAir(
  previous: FlightPhase | null,
  phase: FlightPhase,
): boolean {
  return (
    (previous === "returning" && phase === "detaching") ||
    (previous === "detaching" && phase === "returning")
  )
}

/**
 * How long a stage lasts, or `null` for a resting state. The chrome stages run
 * on the chrome's clock plus slack: the flap may not leave until the band has,
 * and the pill may not fly home until its dock is back on screen.
 */
export function flightHoldMs(
  phase: FlightPhase,
  chromeMs: number,
): number | null {
  switch (phase) {
    case "collapsing":
    case "expanding":
      return chromeMs + FLIGHT_CHROME_SLACK_MS
    case "detaching":
    case "returning":
      return FLIGHT_TRAVEL_HOLD_MS
    case "attaching":
      return FLIGHT_ATTACH_HOLD_MS
    case "docked":
    case "floating":
      return null
  }
}

export function flightNext(phase: FlightPhase): FlightPhase {
  switch (phase) {
    case "collapsing":
      return "detaching"
    case "detaching":
      return "floating"
    case "expanding":
      return "returning"
    case "returning":
      return "attaching"
    case "attaching":
      return "docked"
    case "docked":
    case "floating":
      return phase
  }
}

export function flightAtRest(phase: FlightPhase): boolean {
  return phase === "docked" || phase === "floating"
}

/** Keeps the flap mounted (hidden) during return stages so the flight can measure its landing rect. */
export function flapMounted(phase: FlightPhase): boolean {
  return phase !== "floating"
}

export function flapVisible(phase: FlightPhase): boolean {
  return phase === "docked" || phase === "collapsing"
}

export function pillMounted(phase: FlightPhase): boolean {
  return phase !== "docked" && phase !== "collapsing"
}

/** True during return stages when the flight pins the pill's coordinates
 * instead of the pill's drag state (detach keeps drag coords and only transforms). */
export function flightOwnsPosition(phase: FlightPhase): boolean {
  return phase === "returning" || phase === "attaching"
}

export interface FlightPoint {
  left: number
  top: number
}

/** FLIP translation from `from` to `to` without scaling (the gripless pill
 * matches the flap's box, and scaling would smear borders and glyphs). */
export function flightTranslation(
  from: FlightPoint,
  to: FlightPoint,
): { x: number; y: number } {
  return { x: from.left - to.left, y: from.top - to.top }
}

/** Where a viewport rectangle sits inside its offset parent. */
export function flightOffset(
  rect: FlightPoint,
  parent: FlightPoint,
): { left: number; top: number } {
  return { left: rect.left - parent.left, top: rect.top - parent.top }
}

// Computed `box-shadow` colors are always functional syntax (browsers normalize hex/keywords).
const SHADOW_COLOR =
  /\b(?:rgba?|hsla?|hwb|oklch|oklab|lab|lch|color)\([^()]*\)/gi

/** Returns `shadow` with every color zeroed to transparent for smooth fading
 * (interpolating from `none` snaps), or `null` when nothing can be faded. */
export function transparentShadow(shadow: string | null | undefined): string | null {
  if (!shadow) return null
  const trimmed = shadow.trim()
  if (trimmed === "" || trimmed === "none") return null
  if (!new RegExp(SHADOW_COLOR.source, "i").test(trimmed)) return null
  return trimmed.replace(SHADOW_COLOR, "rgba(0, 0, 0, 0)")
}

// Module-level ref (like `layoutGesture.ts`) so the sibling pill can measure the flap without prop drilling.
let flapElement: HTMLElement | null = null

export function registerFlapElement(el: HTMLElement | null): () => void {
  flapElement = el
  return () => {
    // Guard against React running an old effect cleanup after a successor mount.
    if (flapElement === el) flapElement = null
  }
}

export function peekFlapRect(): DOMRect | null {
  return flapElement?.getBoundingClientRect() ?? null
}

/** CSS custom property publishing the flap's background color for the pill flight. */
export const FLAP_FILL_VAR = "--dux-flap-fill"

// Cached past flap unmount so the settled floating pill keeps the tone of the
// band the flap hung from; page-global because mobile shows one pane at a time.
let lastFlapFill = ""

export function peekFlapFill(): string {
  const published = flapElement?.style.getPropertyValue(FLAP_FILL_VAR).trim()
  if (published) lastFlapFill = published
  return lastFlapFill || "var(--dux-flap-bg)"
}
