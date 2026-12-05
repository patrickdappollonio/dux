import * as React from "react"

import { usePrefersReducedMotion } from "@/hooks/use-reduced-motion"
import {
  holdLayoutForGesture,
  type LayoutGestureHandle,
} from "@/lib/layoutGesture"
import { exitTheater, useDux } from "@/lib/store"
import {
  isTypingSurfaceElement,
  theaterEscapeAction,
  theaterTransitionMs,
} from "@/lib/theater"

/** Holds terminal layout for one refit when top chrome visibility changes after `armed`
 *  becomes true, covering full-pane cover changes where theater mode does not toggle. */
export function useChromeGesture(chromeHidden: boolean, armed: boolean): void {
  const reducedMotion = usePrefersReducedMotion()
  const reducedRef = React.useRef(reducedMotion)
  React.useEffect(() => {
    reducedRef.current = reducedMotion
  }, [reducedMotion])
  // Last chrome state observed while armed; null until the pane publishes.
  const seen = React.useRef<boolean | null>(null)
  const gesture = React.useRef<LayoutGestureHandle | null>(null)

  React.useEffect(() => {
    if (!armed) return
    const previous = seen.current
    seen.current = chromeHidden
    if (previous === null || previous === chromeHidden) return
    const ms = theaterTransitionMs(reducedRef.current)
    const running = gesture.current
    if (running) {
      running.restart(ms)
      return
    }
    gesture.current = holdLayoutForGesture(ms, () => {
      gesture.current = null
    })
  }, [armed, chromeHidden])

  React.useEffect(
    () => () => {
      gesture.current?.cancel()
      gesture.current = null
    },
    [],
  )
}

/** Holds terminal layout for one refit across each theater mode toggle (skipping initial mount),
 *  restarting the hold if toggled again mid-transition. */
export function useTheaterGesture(): void {
  const { theater } = useDux()
  const reducedMotion = usePrefersReducedMotion()
  // Read through a ref so a system setting changing mid-page does not re-fire
  // the effect and start a second gesture over a mode that never moved.
  const reducedRef = React.useRef(reducedMotion)
  React.useEffect(() => {
    reducedRef.current = reducedMotion
  }, [reducedMotion])
  const first = React.useRef(true)
  const gesture = React.useRef<LayoutGestureHandle | null>(null)

  React.useEffect(() => {
    if (first.current) {
      first.current = false
      return
    }
    const ms = theaterTransitionMs(reducedRef.current)
    const running = gesture.current
    if (running) {
      running.restart(ms)
      return
    }
    gesture.current = holdLayoutForGesture(ms, () => {
      gesture.current = null
    })
  }, [theater])

  // Cancel only on unmount (not on theater re-runs, which restart the hold)
  // so teardown releases the global layout hold.
  React.useEffect(
    () => () => {
      gesture.current?.cancel()
      gesture.current = null
    },
    [],
  )
}

/** Exits theater mode on unhandled document-level Escape outside typing surfaces. */
export function useTheaterEscape(): void {
  const { theater } = useDux()

  React.useEffect(() => {
    if (!theater) return
    const onKeyDown = (ev: KeyboardEvent) => {
      const target = ev.target as { tagName?: string; isContentEditable?: boolean } | null
      const action = theaterEscapeAction({
        type: ev.type,
        key: ev.key,
        ctrlKey: ev.ctrlKey,
        shiftKey: ev.shiftKey,
        altKey: ev.altKey,
        metaKey: ev.metaKey,
        isComposing: ev.isComposing,
        keyCode: ev.keyCode,
        inTypingSurface: isTypingSurfaceElement(target),
        defaultPrevented: ev.defaultPrevented,
        theater: true,
      })
      if (action === "none") return
      ev.preventDefault()
      armTheaterToggleFocus()
      exitTheater()
    }
    // Bubble phase so Base UI dismiss hooks mark Escape defaultPrevented first.
    document.addEventListener("keydown", onKeyDown)
    return () => document.removeEventListener("keydown", onKeyDown)
  }, [theater])
}

// Module-level handoff flag because the header toggle and floating pill live
// in separate subtrees and never mount at the same time.
let toggleFocusArmed = false

/** Arms the next theater toggle control (header toggle or pill) to take focus. */
export function armTheaterToggleFocus(): void {
  toggleFocusArmed = true
}

function consumeToggleFocus(): boolean {
  const armed = toggleFocusArmed
  toggleFocusArmed = false
  return armed
}

/** Focuses `ref` once `ready` is true if a theater toggle armed focus handoff
 *  (lets callers wait until a mounted control is visible). */
export function useTheaterToggleFocusWhen(
  ref: React.RefObject<HTMLElement | null>,
  ready: boolean,
): void {
  React.useEffect(() => {
    if (!ready) return
    if (!consumeToggleFocus()) return
    ref.current?.focus()
  }, [ref, ready])
}

/** Focuses the floating pill's exit button on mount when focus handoff is armed,
 *  or when nothing else holds focus, consuming any armed handoff token. */
export function useTheaterPillFocus(
  ref: React.RefObject<HTMLElement | null>,
): void {
  React.useEffect(() => {
    if (consumeToggleFocus()) {
      ref.current?.focus()
      return
    }
    const active = document.activeElement
    if (active !== null && active !== document.body) return
    ref.current?.focus()
  }, [ref])
}
