import { useCallback, useLayoutEffect, useRef, useState } from "react"

import {
  WORKING_BOUNCE_NAME,
  WORKING_PULSE_NAME,
} from "@/hooks/use-working-cue"

const UNFOLD_MS = 180
const CONTENT_FADE_MS = 120

// Both "open" and "closing" render the expanded layout; "closed" renders the rail.
type Phase = "closed" | "open" | "closing"

// Row animations that start together and share one clock across layout swaps.
const CUE_ANIMATIONS = new Set([
  WORKING_BOUNCE_NAME,
  WORKING_PULSE_NAME,
  "working-dots",
])

function cueAnimations(row: Element): CSSAnimation[] {
  if (typeof row.getAnimations !== "function") return []
  return row
    .getAnimations({ subtree: true })
    .filter(
      (a): a is CSSAnimation =>
        "animationName" in a &&
        CUE_ANIMATIONS.has((a as CSSAnimation).animationName),
    )
}

// Swapping rail and expanded layouts toggles display:none and restarts CSS
// animations; snapshot each row's start time before the swap to carry it over.
function readCueClocks(root: Element | null): Map<string, number> {
  const clocks = new Map<string, number>()
  if (!root) return clocks
  for (const row of root.querySelectorAll<HTMLElement>("[data-sidebar-row]")) {
    const key = row.dataset.sidebarRow
    if (!key) continue
    const bounce = cueAnimations(row).find(
      (a) => a.animationName === WORKING_BOUNCE_NAME,
    )
    if (bounce?.startTime != null) clocks.set(key, Number(bounce.startTime))
  }
  return clocks
}

// Chromium replaces newly shown CSS animations over the first few frames, so
// reapply start times across the fade-in (leaving settling or restarted cues alone).
function applyCueClocks(root: Element | null, clocks: Map<string, number>) {
  if (!root || clocks.size === 0) return
  // Keyed by element, not row key: the hidden layout has duplicate keys with no animations.
  const seen = new WeakSet<Element>()
  const released = new WeakSet<Element>()
  // Frames as well as time: a page that is not painting steadily (a busy main
  // thread) can spend the whole fade in one frame.
  const until = performance.now() + CONTENT_FADE_MS
  let frames = 0
  const apply = () => {
    frames += 1
    for (const row of root.querySelectorAll<HTMLElement>("[data-sidebar-row]")) {
      const start = clocks.get(row.dataset.sidebarRow ?? "")
      if (start === undefined || released.has(row)) continue
      const animations = cueAnimations(row)
      const bounce = animations.find(
        (a) => a.animationName === WORKING_BOUNCE_NAME,
      )
      if (!bounce) {
        if (seen.has(row)) released.add(row)
        continue
      }
      seen.add(row)
      if (bounce.effect?.getTiming().iterations !== Infinity) {
        released.add(row)
        continue
      }
      for (const animation of animations) {
        if (animation.effect?.getTiming().iterations !== Infinity) continue
        if (animation.startTime !== start) animation.startTime = start
      }
    }
    if (frames < 8 || performance.now() < until) requestAnimationFrame(apply)
  }
  requestAnimationFrame(apply)
}

function reducedMotion(): boolean {
  return (
    typeof window.matchMedia === "function" &&
    window.matchMedia("(prefers-reduced-motion: reduce)").matches
  )
}

/** Animates the floating sidebar unfolding from and folding back into the collapsed rail
 *  using clip and opacity; `floating` stays true until the fold finishes. */
export function useSidebarUnfold(enabled: boolean, wantOpen: boolean) {
  const [phase, setPhase] = useState<Phase>("closed")
  if (!enabled && phase !== "closed") setPhase("closed")

  const container = useRef<HTMLElement | null>(null)
  const inner = useRef<HTMLElement | null>(null)
  const animations = useRef<Animation[]>([])
  const clocks = useRef<Map<string, number> | null>(null)
  const prevPhase = useRef<Phase>(phase)
  // Whether what is running is the reduced-motion fade rather than the fold.
  const fadedIn = useRef(false)

  const cancelAll = useCallback(() => {
    for (const animation of animations.current) animation.cancel()
    animations.current = []
  }, [])

  // Snapshot cue clocks before changing phase swaps the layout and hides the current rows.
  useLayoutEffect(() => {
    if (!enabled) return
    // The phase is what the layout follows, so it has to move in this layout
    // pass for the swap and its animations to land before the next paint.
    /* eslint-disable react-hooks/set-state-in-effect */
    if (wantOpen && phase === "closed") {
      clocks.current = readCueClocks(container.current)
      setPhase("open")
    } else if (wantOpen && phase === "closing") {
      for (const animation of animations.current) {
        if (animation.playbackRate < 0) animation.reverse()
      }
      setPhase("open")
    } else if (!wantOpen && phase === "open") {
      let master = animations.current[0]
      if (!master || typeof master.reverse !== "function") {
        clocks.current = readCueClocks(container.current)
        setPhase("closed")
        return
      }
      const el = container.current
      if (el && reducedMotion() && !fadedIn.current) {
        cancelAll()
        const fade = el.animate([{ opacity: 0 }, { opacity: 1 }], {
          duration: CONTENT_FADE_MS,
          easing: "ease-out",
          fill: "both",
        })
        animations.current = [fade]
        fadedIn.current = true
        master = fade
      }
      for (const animation of animations.current) {
        if (animation.playbackRate > 0) animation.reverse()
      }
      master.onfinish = () => {
        if (master.playbackRate > 0) return
        clocks.current = readCueClocks(container.current)
        setPhase("closed")
      }
      setPhase("closing")
    }
    /* eslint-enable react-hooks/set-state-in-effect */
  }, [enabled, wantOpen, phase, cancelAll])

  useLayoutEffect(() => {
    const from = prevPhase.current
    prevPhase.current = phase
    const el = container.current
    const sections = inner.current
    if (phase === from || !el) return
    if (phase === "open" && from === "closed") {
      cancelAll()
      if (clocks.current) applyCueClocks(el, clocks.current)
      clocks.current = null
      if (typeof el.animate !== "function") return
      const timing = {
        duration: UNFOLD_MS,
        easing: "ease-out",
        fill: "both" as const,
      }
      fadedIn.current = reducedMotion()
      if (fadedIn.current) {
        animations.current = [
          el.animate([{ opacity: 0 }, { opacity: 1 }], {
            ...timing,
            duration: CONTENT_FADE_MS,
          }),
        ]
        return
      }
      // Negative end insets leave room for the sidebar's box-shadow.
      const beyondRail = el.offsetWidth - railWidth(el)
      animations.current = [
        el.animate(
          [
            { clipPath: `inset(0 ${beyondRail}px 0 0)` },
            { clipPath: "inset(0 -100px -100px 0)" },
          ],
          timing,
        ),
        ...Array.from(sections?.children ?? []).map((child) =>
          child.animate([{ opacity: 0 }, { opacity: 1 }], {
            ...timing,
            duration: CONTENT_FADE_MS,
          }),
        ),
      ]
    } else if (phase === "closed") {
      cancelAll()
      // Suppress the container's width transition via forced reflow; the fold already narrowed it.
      const transition = el.style.transition
      el.style.transition = "none"
      void el.offsetWidth
      el.style.transition = transition
      if (clocks.current) applyCueClocks(el, clocks.current)
      clocks.current = null
      if (from !== "closing" || typeof el.animate !== "function") return
      animations.current = Array.from(sections?.children ?? []).map((child) =>
        child.animate([{ opacity: 0 }, { opacity: 1 }], {
          duration: CONTENT_FADE_MS,
          easing: "ease-out",
        }),
      )
    }
  }, [phase, cancelAll])

  useLayoutEffect(() => cancelAll, [cancelAll])

  return {
    floating: enabled && phase !== "closed",
    attachContainer: useCallback((el: HTMLElement | null) => {
      container.current = el
    }, []),
    attachInner: useCallback((el: HTMLElement | null) => {
      inner.current = el
    }, []),
  }
}

// The rail's width is the gap's: the gap keeps the collapsed width while the
// container floats.
function railWidth(container: HTMLElement): number {
  const gap = container.parentElement?.querySelector<HTMLElement>(
    '[data-slot="sidebar-gap"]',
  )
  return gap?.offsetWidth ?? 48
}
