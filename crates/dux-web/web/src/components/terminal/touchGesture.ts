// Disambiguates single-finger touch gestures into scroll, long-press selection,
// or tap; any second finger cancels the active gesture without clearing selection.
export type TouchGestureOutcome = {
  wasTap: boolean
  // Mutually exclusive with wasTap so lifting after selection never raises the keyboard.
  wasSelecting: boolean
}

export type TouchGestureClient = {
  // Queried on every move because the terminal can enter or leave alt-screen mid-drag.
  scrollAllowed: () => boolean
  // Fires on every new touch and gesture end to drop holds and anchors.
  onGestureReset: () => void
  /// The gesture is over (a lift or a cancel): release what it held back.
  onGestureFinished: () => void
  // Fires at LONG_PRESS_MS; commits the gesture to selection even over blank space.
  onLongPress: (touch: Touch) => void
  onSelectMove: (touch: Touch) => void
  // Fires once per gesture when movement passes SCROLL_THRESHOLD_PX.
  onScrollStart: () => void
  // Receives accumulated delta pixels and returns the unconsumed pixel remainder.
  onScrollMove: (accumPx: number, touch: Touch) => number
  onLift: (outcome: TouchGestureOutcome, e: TouchEvent) => void
}

export const LONG_PRESS_MS = 400
export const SCROLL_THRESHOLD_PX = 8

export type TouchGesture = {
  // Attaches touch listeners directly (working on touchscreen laptops too);
  // non-passive touchend does not block browser scroll optimizations.
  attach: (container: Element) => void
  dispose: () => void
}

export function createTouchGesture(client: TouchGestureClient): TouchGesture {
  let lastY = 0
  let accum = 0
  let scrolling = false
  let active = false
  let selecting = false
  let longPressTimer: ReturnType<typeof setTimeout> | undefined
  let attached: Element | null = null

  const onTouchStart = (e: TouchEvent) => {
    clearTimeout(longPressTimer)
    if (e.touches.length !== 1) {
      active = false
      scrolling = false
      selecting = false
      client.onGestureReset()
      return
    }
    active = true
    scrolling = false
    selecting = false
    client.onGestureReset()
    accum = 0
    lastY = e.touches[0].clientY
    const start = e.touches[0]
    longPressTimer = setTimeout(() => {
      selecting = true
      client.onLongPress(start)
    }, LONG_PRESS_MS)
  }

  const onTouchMove = (e: TouchEvent) => {
    if (!active || e.touches.length !== 1) return
    if (selecting) {
      e.preventDefault()
      client.onSelectMove(e.touches[0])
      return
    }
    if (!client.scrollAllowed()) return
    const y = e.touches[0].clientY
    accum += y - lastY
    lastY = y
    if (!scrolling && Math.abs(accum) < SCROLL_THRESHOLD_PX) return
    if (!scrolling) {
      clearTimeout(longPressTimer)
      scrolling = true
      client.onScrollStart()
    }
    e.preventDefault()
    accum = client.onScrollMove(accum, e.touches[0])
  }

  const reset = () => {
    clearTimeout(longPressTimer)
    active = false
    scrolling = false
    selecting = false
    client.onGestureReset()
    client.onGestureFinished()
  }

  const onTouchEnd = (e: TouchEvent) => {
    const outcome: TouchGestureOutcome = {
      wasTap: active && !scrolling && !selecting,
      wasSelecting: selecting,
    }
    reset()
    client.onLift(outcome, e)
  }

  const onTouchCancel = () => reset()

  return {
    attach(container) {
      attached = container
      container.addEventListener("touchstart", onTouchStart as EventListener, {
        passive: true,
      })
      container.addEventListener("touchmove", onTouchMove as EventListener, {
        passive: false,
      })
      container.addEventListener("touchend", onTouchEnd as EventListener, {
        passive: false,
      })
      container.addEventListener("touchcancel", onTouchCancel as EventListener, {
        passive: true,
      })
    },
    dispose() {
      // Release resize holds and stop any active selection auto-scroll timer before detaching.
      reset()
      clearTimeout(longPressTimer)
      attached?.removeEventListener("touchstart", onTouchStart as EventListener)
      attached?.removeEventListener("touchmove", onTouchMove as EventListener)
      attached?.removeEventListener("touchend", onTouchEnd as EventListener)
      attached?.removeEventListener(
        "touchcancel",
        onTouchCancel as EventListener,
      )
      attached = null
    },
  }
}
