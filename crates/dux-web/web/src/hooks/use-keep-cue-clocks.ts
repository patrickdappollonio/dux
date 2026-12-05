import { useCallback, useLayoutEffect, useRef } from "react"

import {
  WORKING_BOUNCE_NAME,
  WORKING_PULSE_NAME,
} from "@/hooks/use-working-cue"

// Window to keep re-syncing moved animations: Chromium can replace a moved
// element's CSS animations across its first frames; bounds both time and frames.
const CORRECT_MS = 120
const CORRECT_FRAMES = 8

function cueAnimations(el: Element): CSSAnimation[] {
  if (typeof el.getAnimations !== "function") return []
  return el
    .getAnimations({ subtree: true })
    .filter(
      (a): a is CSSAnimation =>
        "animationName" in a &&
        ((a as CSSAnimation).animationName === WORKING_BOUNCE_NAME ||
          (a as CSSAnimation).animationName === WORKING_PULSE_NAME),
    )
}

/** Preserves shared working-cue animation `startTime` across DOM reorders
 * (Chromium restarts CSS animations on moved nodes); skips settling/stopped cues.
 * @param orderKey Changes whenever the pill order changes.
 * @returns Ref for the strip element; each pill carries `data-cue-key`.
 */
export function useKeepCueClocks(orderKey: string) {
  const root = useRef<HTMLElement | null>(null)
  const clocks = useRef<Map<string, number>>(new Map())
  const lastOrder = useRef(orderKey)
  const run = useRef(0)

  const attach = useCallback((el: HTMLElement | null) => {
    root.current = el
  }, [])

  useLayoutEffect(() => {
    const strip = root.current
    if (!strip) return
    const read = () => {
      const next = new Map<string, number>()
      for (const pill of strip.querySelectorAll<HTMLElement>("[data-cue-key]")) {
        const bounce = cueAnimations(pill).find(
          (a) => a.animationName === WORKING_BOUNCE_NAME,
        )
        if (bounce?.startTime != null && pill.dataset.cueKey) {
          next.set(pill.dataset.cueKey, Number(bounce.startTime))
        }
      }
      return next
    }
    const moved = lastOrder.current !== orderKey
    lastOrder.current = orderKey
    if (!moved) {
      clocks.current = read()
      return
    }
    const held = clocks.current
    if (held.size === 0) return
    const mine = ++run.current
    const released = new WeakSet<Element>()
    const seen = new WeakSet<Element>()
    const until = performance.now() + CORRECT_MS
    let frames = 0
    // Cancel correction on tab hide so paused rAF cannot stamp a stale clock onto a later cycle.
    const onVisibility = () => {
      if (!document.hidden) return
      document.removeEventListener("visibilitychange", onVisibility)
      if (run.current === mine) run.current += 1
    }
    document.addEventListener("visibilitychange", onVisibility)
    const correct = () => {
      if (mine !== run.current) return
      frames += 1
      for (const pill of strip.querySelectorAll<HTMLElement>("[data-cue-key]")) {
        const start = held.get(pill.dataset.cueKey ?? "")
        if (start === undefined || released.has(pill)) continue
        const animations = cueAnimations(pill)
        const bounce = animations.find((a) => a.animationName === WORKING_BOUNCE_NAME)
        if (!bounce) {
          // Cue ended mid-window; release pill so any later restart keeps its own clock.
          if (seen.has(pill)) released.add(pill)
          continue
        }
        seen.add(pill)
        if (bounce.effect?.getTiming().iterations !== Infinity) {
          released.add(pill)
          continue
        }
        for (const animation of animations) {
          if (animation.effect?.getTiming().iterations !== Infinity) continue
          if (animation.startTime !== start) animation.startTime = start
        }
      }
      if (frames < CORRECT_FRAMES || performance.now() < until) {
        requestAnimationFrame(correct)
      } else {
        document.removeEventListener("visibilitychange", onVisibility)
        clocks.current = read()
      }
    }
    requestAnimationFrame(correct)
  })

  return attach
}
