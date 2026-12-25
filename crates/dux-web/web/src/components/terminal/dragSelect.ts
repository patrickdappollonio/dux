// Holds a mouse press while the program tracks the mouse (`ui.drag_selects_text`): a click
// reaches xterm whole on release, and a drag becomes xterm's own forced selection.
import type { Terminal } from "@xterm/xterm"

import { mousePressRoute } from "@/lib/termkeys"
import { isDuxReplay, markDuxReplay } from "@/lib/termreplay"

import type { Disposable } from "./channels"
import { DRAG_THRESHOLD_PX } from "./constants"
import type { LinkPress } from "./linkPress"

type DragSelectDeps = {
  term: Terminal
  // The pane; its link machine's capture listener on it was added first and runs first.
  container: HTMLElement
  links: Pick<LinkPress, "pressClaimed" | "forgetPress">
  isMac: boolean
  enabled: () => boolean
  pointerType: () => string
}

type Point = { x: number; y: number }

type Gesture =
  | { kind: "idle" }
  // A plain press nothing has been sent for yet; `onLink` when the link
  // machine swallowed it, which then decides a click itself.
  | { kind: "held"; press: MouseEvent; at: Point; onLink: boolean }
  // A press under the modifier, sent to the program; its moves and release
  // follow with the modifier taken off.
  | { kind: "program"; at: Point }

// A copy of `source` as dux's own replay, with `over` applied.
function replay(type: string, source: MouseEvent, over: MouseEventInit = {}): MouseEvent {
  return markDuxReplay(
    new MouseEvent(type, {
      bubbles: true,
      cancelable: true,
      view: source.view,
      clientX: source.clientX,
      clientY: source.clientY,
      screenX: source.screenX,
      screenY: source.screenY,
      button: source.button,
      buttons: source.buttons,
      detail: source.detail,
      ctrlKey: source.ctrlKey,
      shiftKey: source.shiftKey,
      altKey: source.altKey,
      metaKey: source.metaKey,
      ...over,
    }),
  )
}

export function attachDragSelect(deps: DragSelectDeps): Disposable {
  const { term, container, links, isMac } = deps
  let gesture: Gesture = { kind: "idle" }
  // The modifier xterm reads as forcing its selection (Option on a Mac, Shift
  // elsewhere), cleared from what the program is sent.
  const withoutModifier: MouseEventInit = isMac ? { altKey: false } : { shiftKey: false }

  // Dispatched at xterm's root element: its mouse reporting and its selection
  // listen there, its link detection one level down does not.
  const toXterm = (event: MouseEvent) => term.element?.dispatchEvent(event)

  const disarm = () => {
    window.removeEventListener("mousemove", onMove, true)
    window.removeEventListener("mouseup", onRelease, true)
    window.removeEventListener("blur", onLost)
  }
  const arm = (next: Gesture) => {
    gesture = next
    window.addEventListener("mousemove", onMove, true)
    window.addEventListener("mouseup", onRelease, true)
    window.addEventListener("blur", onLost)
  }
  const finish = () => {
    gesture = { kind: "idle" }
    disarm()
  }

  const onPress = (e: MouseEvent) => {
    if (isDuxReplay(e) || e.button !== 0) return
    finish()
    if (deps.pointerType() === "touch") return
    const screen = term.element?.querySelector(".xterm-screen")
    if (!(e.target instanceof Node) || !screen?.contains(e.target)) return
    const route = mousePressRoute(e, {
      dragSelects: deps.enabled(),
      mouseTracking: term.modes.mouseTrackingMode !== "none",
      isMac,
    })
    if (route === "leave") return
    const at = { x: e.clientX, y: e.clientY }
    if (links.pressClaimed()) {
      // A press under the modifier on a link stays the link machine's alone.
      if (route === "hold") arm({ kind: "held", press: e, at, onLink: true })
      return
    }
    e.stopPropagation()
    e.preventDefault()
    if (route === "program") {
      term.clearSelection()
      toXterm(replay("mousedown", e, withoutModifier))
      arm({ kind: "program", at })
      return
    }
    // xterm focuses itself on a press it sees; this one it does not see yet.
    term.focus()
    arm({ kind: "held", press: e, at, onLink: false })
  }

  const onMove = (e: MouseEvent) => {
    if (isDuxReplay(e)) return
    if (gesture.kind === "program") {
      gesture.at = { x: e.clientX, y: e.clientY }
      e.stopImmediatePropagation()
      e.target?.dispatchEvent(replay("mousemove", e, withoutModifier))
      return
    }
    if (gesture.kind !== "held") return
    const { press, at, onLink } = gesture
    if (Math.hypot(e.clientX - at.x, e.clientY - at.y) < DRAG_THRESHOLD_PX) return
    finish()
    if (onLink) links.forgetPress()
    // Forced, with Alt off elsewhere so it is no column selection, as a single click so it runs by
    // character; this move then reaches xterm's selection, which listens from now on.
    toXterm(
      replay("mousedown", press, { shiftKey: !isMac, altKey: isMac, detail: 1, buttons: 1 }),
    )
  }

  const onRelease = (e: MouseEvent) => {
    if (isDuxReplay(e) || e.button !== 0) return
    const current = gesture
    finish()
    if (current.kind === "program") {
      e.stopImmediatePropagation()
      e.target?.dispatchEvent(replay("mouseup", e, withoutModifier))
      return
    }
    if (current.kind !== "held" || current.onLink) return
    // The program gets the click at the cell that was pressed.
    e.stopImmediatePropagation()
    term.clearSelection()
    toXterm(replay("mousedown", current.press, { buttons: 1 }))
    toXterm(replay("mouseup", current.press, { detail: e.detail, buttons: 0 }))
  }

  // A held press sent the program nothing; a drag sent to it gets its release.
  const onLost = () => {
    const current = gesture
    finish()
    if (current.kind !== "program") return
    toXterm(
      markDuxReplay(
        new MouseEvent("mouseup", {
          bubbles: true,
          cancelable: true,
          clientX: current.at.x,
          clientY: current.at.y,
          button: 0,
          buttons: 0,
        }),
      ),
    )
  }

  container.addEventListener("mousedown", onPress, true)
  return {
    dispose: () => {
      container.removeEventListener("mousedown", onPress, true)
      finish()
    },
  }
}
