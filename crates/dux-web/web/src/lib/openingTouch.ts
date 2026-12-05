// Swallows the lift and compatibility mouse/click events of a touch that opened a menu.
// `mousedown` is omitted from disarming inputs because browsers synthesize it after `touchend`; real mice emit `pointerdown`.

let touchDown = false
let tracking: Document | null = null

/** Starts watching whether a finger is down. Safe to call again. */
export function trackTouches(doc: Document = document): void {
  if (tracking === doc) return
  tracking = doc
  const begin = (event: Event) => {
    touchDown = ((event as TouchEvent).touches?.length ?? 1) > 0
  }
  const end = (event: Event) => {
    touchDown = ((event as TouchEvent).touches?.length ?? 0) > 0
  }
  doc.addEventListener("touchstart", begin, { capture: true, passive: true })
  doc.addEventListener("touchend", end, { capture: true, passive: true })
  doc.addEventListener("touchcancel", end, { capture: true, passive: true })
}

export function touchIsDown(): boolean {
  return touchDown
}

const SWALLOWED = ["click", "auxclick", "mouseup"] as const
const RELEASES = ["touchend", "touchcancel"] as const
const NEW_INPUT = ["touchstart", "pointerdown", "keydown"] as const

/** Arms the guard if a finger is currently down and returns a cleanup callback (no-op otherwise). */
export function guardOpeningTouch(doc: Document = document): () => void {
  if (!touchDown) return () => {}
  let armed = true
  const cancel = (event: Event) => {
    if (armed && event.cancelable) event.preventDefault()
  }
  const swallow = (event: Event) => {
    if (!armed) return
    event.preventDefault()
    event.stopPropagation()
  }
  const disarm = () => {
    armed = false
  }
  for (const type of NEW_INPUT) doc.addEventListener(type, disarm, { capture: true })
  for (const type of RELEASES) doc.addEventListener(type, cancel, { capture: true, passive: false })
  for (const type of SWALLOWED) doc.addEventListener(type, swallow, { capture: true })
  return () => {
    for (const type of NEW_INPUT) doc.removeEventListener(type, disarm, { capture: true })
    for (const type of RELEASES) doc.removeEventListener(type, cancel, { capture: true })
    for (const type of SWALLOWED) doc.removeEventListener(type, swallow, { capture: true })
  }
}
