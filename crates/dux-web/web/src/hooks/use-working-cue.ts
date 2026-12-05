import * as React from "react"

import { usePrefersReducedMotion } from "@/hooks/use-reduced-motion"

import {
  type SettlingAnimationHandlers,
  useSettlingAnimation,
} from "@/hooks/use-settling-animation"

// The glyph's working cue, shared by every surface that bounces a working
// glyph (the sidebar list's agent and terminal rows, the collapsed rail and the
// tab strips) through `WorkingGlyph`: the pulse on the glyph plus four bounces
// per pulse on a frame around it, on the shared clock. The tests titled
// `USER-LOCKED: working glyph bounces with the pulse and settles at rest` pin
// the bounce.
//
// The two ride separate elements on purpose. Every stop, a plain one or a
// higher state (typing, needs-you) taking over, is the same stop: the pulse
// yields at once, because it must never run inside the attention blink, and
// the bounce in flight finishes and rests exactly at translateY(0). With both
// in one `animation` list, dropping the pulse would be a restyle of the very
// element the bounce runs on; on a frame of its own, the bounce is never
// touched by it. Splitting them costs nothing in phase: both classes land in
// the same commit, so both animations start on the same style change, and in
// Chromium they were measured to share one startTime.
export const WORKING_BOUNCE_NAME = "working-bounce"
export const WORKING_PULSE_NAME = "working-pulse"
export const WORKING_BOUNCE_ANIMATION = "motion-safe:animate-working-bounce"
export const WORKING_PULSE_ANIMATION = "motion-safe:animate-working-pulse"
// Opacity ease-back duration when the pulse yields on stop.
export const WORKING_PULSE_FADE_MS = 300

function pageHidden(): boolean {
  return typeof document !== "undefined" && document.hidden
}

function findAnimation(el: Element | null, name: string): Animation | undefined {
  if (!el || typeof el.getAnimations !== "function") return undefined
  return el.getAnimations().find((a) => (a as CSSAnimation).animationName === name)
}

// When work resumes mid-settle, align the restarted pulse's startTime with
// the still-running bounce so pulse and bounce boundaries stay in phase.
function anchorPulse(frame: Element | null, target: Element | null) {
  const pulse = findAnimation(target, WORKING_PULSE_NAME)
  const bounce = findAnimation(frame, WORKING_BOUNCE_NAME)
  if (!pulse || !bounce || bounce.startTime === null) return
  if (pulse.startTime !== bounce.startTime) pulse.startTime = bounce.startTime
}

/** Syncs `targetRef`'s working pulse with `frameRef`'s bounce on mid-settle resume.
 *  Call in a common parent so both child refs and classes exist before the layout effect runs. */
export function useWorkingPulseAnchor(
  working: boolean,
  frameRef: React.RefObject<Element | null>,
  targetRef: React.RefObject<Element | null>,
) {
  React.useLayoutEffect(() => {
    if (working) anchorPulse(frameRef.current, targetRef.current)
  }, [working, frameRef, targetRef])
}

/** Drives a working glyph's frame bounce, glyph pulse, and post-stop opacity ease;
 *  `landing` stays true until both finish so a subsequent look does not overlap them. */
export function useWorkingCue<B extends Element, G extends Element>(
  working: boolean,
  { bounce: bounces = true }: { bounce?: boolean } = {},
): {
  bouncing: boolean
  pulsing: boolean
  landing: boolean
  attachBounce: (el: B | null) => void
  attachPulse: (el: G | null) => void
  handlers: SettlingAnimationHandlers
} {
  const bounce = useSettlingAnimation<B>(working && bounces, WORKING_BOUNCE_NAME)
  const [frame, setFrame] = React.useState<B | null>(null)
  const [glyph, setGlyph] = React.useState<G | null>(null)
  const fade = React.useRef<Animation | null>(null)
  const [fading, setFading] = React.useState(false)
  const reduced = usePrefersReducedMotion()

  const [prevWorking, setPrevWorking] = React.useState(working)
  const [leaving, setLeaving] = React.useState(false)
  let leavingNow = leaving
  if (working !== prevWorking) {
    setPrevWorking(working)
    leavingNow = !working
    setLeaving(leavingNow)
  }

  // Removing a CSS animation snaps opacity to 1 in Chromium instead of transitioning;
  // read the pulse's computed opacity before paint, ease to 1 via WAAPI, then drop it.
  React.useLayoutEffect(() => {
    if (!leaving) return
    const pulse = findAnimation(glyph, WORKING_PULSE_NAME)
    if (
      glyph &&
      pulse &&
      !reduced &&
      !pageHidden() &&
      typeof glyph.animate === "function"
    ) {
      const from = window.getComputedStyle(glyph).opacity
      const animation = glyph.animate([{ opacity: from }, { opacity: "1" }], {
        duration: WORKING_PULSE_FADE_MS,
        easing: "ease-out",
      })
      fade.current = animation
      // A cancel rejects the promise, and a cancelled ease is just as done.
      const done = () => {
        if (fade.current !== animation) return
        fade.current = null
        setFading(false)
      }
      animation.finished.then(done, done)
    }
    setFading(fade.current !== null)
    setLeaving(false)
  }, [leaving, glyph, reduced])

  React.useLayoutEffect(() => {
    if (!working && !reduced) return
    fade.current?.cancel()
    fade.current = null
    // eslint-disable-next-line react-hooks/set-state-in-effect
    setFading(false)
  }, [working, reduced])
  React.useEffect(() => {
    if (!fading) return
    const onVisibility = () => {
      if (pageHidden()) fade.current?.cancel()
    }
    document.addEventListener("visibilitychange", onVisibility)
    return () => document.removeEventListener("visibilitychange", onVisibility)
  }, [fading])

  React.useLayoutEffect(() => {
    if (working) anchorPulse(frame, glyph)
  }, [working, glyph, frame])

  const { attach } = bounce
  const attachBounce = React.useCallback(
    (el: B | null) => {
      attach(el)
      setFrame(el)
    },
    [attach],
  )

  return {
    bouncing: bounce.running,
    pulsing: working || leavingNow,
    // True on the stop render itself, before the ease layout effect runs, so a next look waits.
    landing: !working && !reduced && (bounce.running || fading || leavingNow),
    attachBounce,
    attachPulse: setGlyph,
    handlers: bounce.handlers,
  }
}

// Active-phase start times keyed by `${key}|${animationName}` so remounted glyphs
// inherit running cues; entries live only while at least one holder stays mounted.
const cueClocks = new Map<string, number>()
const cueHolders = new Map<string, number>()

function forgetKey(key: string): void {
  for (const slot of [...cueClocks.keys()]) {
    if (slot.startsWith(`${key}|`)) cueClocks.delete(slot)
  }
}

/** Retains `key`'s cue clocks while mounted; releases defer cleanup by a microtask
 *  so a replacement mounted in the same commit still finds them. */
export function holdCueClock(key: string): () => void {
  cueHolders.set(key, (cueHolders.get(key) ?? 0) + 1)
  return () => {
    const left = (cueHolders.get(key) ?? 1) - 1
    if (left > 0) {
      cueHolders.set(key, left)
      return
    }
    cueHolders.delete(key)
    queueMicrotask(() => {
      if (!cueHolders.has(key)) forgetKey(key)
    })
  }
}

/** Records or applies `key`'s active-phase animation start times on `el` across remounts,
 *  adjusting for animation delay so delayed and fresh mounts align. */
export function carryCueClock(el: Element | null, key: string, carry: boolean): void {
  if (!el || typeof el.getAnimations !== "function") return
  for (const animation of el.getAnimations()) {
    const name = (animation as CSSAnimation).animationName
    if (typeof name !== "string" || name === WORKING_BOUNCE_NAME) continue
    const slot = `${key}|${name}`
    const delay = Number(animation.effect?.getComputedTiming().delay ?? 0)
    const recorded = cueClocks.get(slot)
    if (carry && recorded !== undefined) {
      const start = recorded - delay
      if (animation.startTime !== start) animation.startTime = start
    }
    const record = () => {
      if (animation.startTime !== null && cueHolders.has(key)) {
        cueClocks.set(slot, Number(animation.startTime) + delay)
      }
    }
    if (animation.startTime !== null) record()
    else animation.ready?.then(record, () => {})
  }
}

/** Clears recorded clocks for `key`: the named animation, or all non-pulse
 *  animations when `name` is omitted. */
export function forgetCueClock(key: string, name?: string): void {
  if (name !== undefined) {
    cueClocks.delete(`${key}|${name}`)
    return
  }
  for (const slot of [...cueClocks.keys()]) {
    if (slot.startsWith(`${key}|`) && slot !== `${key}|${WORKING_PULSE_NAME}`) cueClocks.delete(slot)
  }
}
