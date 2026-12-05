import * as React from "react"

import {
  DIVIDER_HELD_ATTR,
  DIVIDER_HELD_OFF,
  DIVIDER_HELD_ON,
  DIVIDER_TARGET_MIN,
  dividerCursor,
  dividerPressHits,
} from "@/lib/paneDivider"
import { beginLayoutGesture, endLayoutGesture } from "@/lib/layoutGesture"
import { useIsCoarsePointer } from "@/hooks/use-coarse-pointer"

// Mirrors react-resizable-panels 4.11.2: captures document pointer events
// against the grab band rather than element hit-testing so overlays cannot swallow drags.

export interface DividerDragHandlers {
  /** The press was accepted; snapshot whatever the delta will be measured from. */
  onGrab?: () => void
  /** Live during the drag; `deltaX` is signed pixels from the press point. */
  onDrag: (deltaX: number) => void
  /** End of a completed gesture, with the final delta. */
  onDrop: (deltaX: number) => void
  /** The browser took the gesture away; nothing should be committed. */
  onCancel?: () => void
  /** Double-click inside the band. */
  onReset?: () => void
}

const CURSOR_STYLE_ID = "dux-divider-cursor"

// Shared across mounted dividers so sequential hovers cannot orphan the cursor style.
const cursorClaims = new Set<symbol>()

function syncCursorStyle() {
  const existing = document.getElementById(CURSOR_STYLE_ID)
  if (cursorClaims.size === 0) {
    existing?.remove()
    return
  }
  const cursor = dividerCursor(navigator.userAgent)
  const rule = `*, *:hover { cursor: ${cursor} !important; }`
  if (existing) {
    if (existing.textContent !== rule) existing.textContent = rule
    return
  }
  const style = document.createElement("style")
  style.id = CURSOR_STYLE_ID
  style.textContent = rule
  document.head.append(style)
}

function claimCursor(owner: symbol, claimed: boolean) {
  if (claimed) cursorClaims.add(owner)
  else cursorClaims.delete(owner)
  syncCursorStyle()
}

// Kept present as on/off rather than toggled off so tests can identify every
// divider participating in held-state styling.
function paintHeld(el: HTMLElement | null, held: boolean) {
  el?.setAttribute(DIVIDER_HELD_ATTR, held ? DIVIDER_HELD_ON : DIVIDER_HELD_OFF)
}

/** Publishes held paint and layout-gesture bracketing for a react-resizable-panels
 * separator (4.11.2 has no pointercancel listener, so its own active state can stick). */
export function useDividerHeld(): React.RefObject<HTMLDivElement | null> {
  const ref = React.useRef<HTMLDivElement | null>(null)
  const coarse = useIsCoarsePointer()

  React.useEffect(() => {
    const minWidth = coarse
      ? DIVIDER_TARGET_MIN.coarse
      : DIVIDER_TARGET_MIN.fine
    let heldPointer: number | null = null
    let holding = false

    const hold = () => {
      if (holding) return
      holding = true
      beginLayoutGesture()
    }
    const unhold = () => {
      if (!holding) return
      holding = false
      endLayoutGesture()
    }

    const onPointerDown = (event: PointerEvent) => {
      // Deliberately skips defaultPrevented (unlike useDividerDrag): the panel
      // library's capture listener may claim the press first, and this only paints.
      if (heldPointer !== null) return
      if (event.pointerType === "mouse" && event.button > 0) return
      if (!dividerPressHits(ref.current, event, minWidth)) return
      heldPointer = event.pointerId
      paintHeld(ref.current, true)
      hold()
    }

    const onPointerEnd = (event: PointerEvent) => {
      if (heldPointer === null || event.pointerId !== heldPointer) return
      heldPointer = null
      paintHeld(ref.current, false)
      unhold()
    }

    const el = ref.current
    paintHeld(el, false)
    document.addEventListener("pointerdown", onPointerDown, true)
    document.addEventListener("pointerup", onPointerEnd, true)
    document.addEventListener("pointercancel", onPointerEnd, true)
    // lostpointercapture covers unmounts or OS capture handoffs that emit no pointerup.
    el?.addEventListener("lostpointercapture", onPointerEnd as EventListener)
    return () => {
      document.removeEventListener("pointerdown", onPointerDown, true)
      document.removeEventListener("pointerup", onPointerEnd, true)
      document.removeEventListener("pointercancel", onPointerEnd, true)
      el?.removeEventListener(
        "lostpointercapture",
        onPointerEnd as EventListener,
      )
      unhold()
    }
  }, [coarse])

  return ref
}

export function useDividerDrag(
  handlers: DividerDragHandlers,
): React.RefObject<HTMLDivElement | null> {
  const ref = React.useRef<HTMLDivElement | null>(null)
  const coarse = useIsCoarsePointer()

  const handlersRef = React.useRef(handlers)
  React.useEffect(() => {
    handlersRef.current = handlers
  })

  React.useEffect(() => {
    const owner = Symbol("divider")
    const minWidth = coarse
      ? DIVIDER_TARGET_MIN.coarse
      : DIVIDER_TARGET_MIN.fine
    let activePointer: number | null = null
    let startX = 0
    let lastDeltaX = 0

    const hits = (event: PointerEvent | MouseEvent) =>
      dividerPressHits(ref.current, event, minWidth)

    const paintState = (active: boolean) => {
      paintHeld(ref.current, active)
    }

    const release = () => {
      activePointer = null
      claimCursor(owner, false)
      paintState(false)
    }

    const finish = () => {
      const delta = lastDeltaX
      release()
      handlersRef.current.onDrop(delta)
    }

    const onPointerDown = (event: PointerEvent) => {
      if (event.defaultPrevented) return
      if (activePointer !== null) return
      if (event.pointerType === "mouse" && event.button > 0) return
      if (!hits(event)) return
      event.preventDefault()
      activePointer = event.pointerId
      startX = event.clientX
      lastDeltaX = 0
      handlersRef.current.onGrab?.()
      const el = ref.current
      // Moves keyboard focus without showing a focus ring on pointer press.
      el?.focus({ preventScroll: true, focusVisible: false })
      el?.setPointerCapture?.(event.pointerId)
      claimCursor(owner, true)
      paintState(true)
    }

    const onPointerMove = (event: PointerEvent) => {
      if (activePointer === null) {
        // Show resize cursor across the wider grab band while hovering.
        claimCursor(owner, event.pointerType === "mouse" && hits(event))
        return
      }
      if (event.pointerId !== activePointer) return
      // End drag if pointerup was lost outside the window or swallowed by a native drag.
      if (event.pointerType === "mouse" && event.buttons === 0) {
        finish()
        return
      }
      lastDeltaX = event.clientX - startX
      handlersRef.current.onDrag(lastDeltaX)
    }

    const onPointerUp = (event: PointerEvent) => {
      if (activePointer === null || event.pointerId !== activePointer) return
      lastDeltaX = event.clientX - startX
      finish()
    }

    const onPointerCancel = (event: PointerEvent) => {
      if (activePointer === null || event.pointerId !== activePointer) return
      release()
      handlersRef.current.onCancel?.()
    }

    const onLostCapture = (event: PointerEvent) => {
      if (activePointer === null || event.pointerId !== activePointer) return
      finish()
    }

    const onPointerLeave = () => {
      if (activePointer !== null) return
      claimCursor(owner, false)
    }

    const onDoubleClick = (event: MouseEvent) => {
      if (event.defaultPrevented || !handlersRef.current.onReset) return
      if (!hits(event)) return
      event.preventDefault()
      handlersRef.current.onReset()
    }

    const el = ref.current
    paintState(false)
    document.addEventListener("pointerdown", onPointerDown, true)
    document.addEventListener("pointermove", onPointerMove, true)
    document.addEventListener("pointerup", onPointerUp, true)
    document.addEventListener("pointercancel", onPointerCancel, true)
    document.addEventListener("pointerleave", onPointerLeave, true)
    document.addEventListener("dblclick", onDoubleClick, true)
    el?.addEventListener("lostpointercapture", onLostCapture as EventListener)
    return () => {
      document.removeEventListener("pointerdown", onPointerDown, true)
      document.removeEventListener("pointermove", onPointerMove, true)
      document.removeEventListener("pointerup", onPointerUp, true)
      document.removeEventListener("pointercancel", onPointerCancel, true)
      document.removeEventListener("pointerleave", onPointerLeave, true)
      document.removeEventListener("dblclick", onDoubleClick, true)
      el?.removeEventListener(
        "lostpointercapture",
        onLostCapture as EventListener,
      )
      release()
    }
  }, [coarse])

  return ref
}
