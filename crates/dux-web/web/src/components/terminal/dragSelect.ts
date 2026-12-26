// Holds a mouse press while the program tracks the mouse (`ui.drag_selects_text`): a click
// reaches xterm whole on release, and a drag becomes xterm's own forced selection.
import type { Terminal } from "@xterm/xterm"

import { xtermForcesSelectionWithOption } from "@/lib/platform"
import { mousePressRoute } from "@/lib/termkeys"
import { isDuxReplay, markDuxReplay } from "@/lib/termreplay"

import type { Disposable } from "./channels"
import { DRAG_THRESHOLD_PX } from "./constants"
import type { LinkPress } from "./linkPress"

type DragSelectDeps = {
  term: Terminal
  container: HTMLElement
  links: Pick<LinkPress, "claims" | "forgetPress">
  // Which modifier sends a drag to the program: Option on a Mac, Shift elsewhere.
  isMac: boolean
  enabled: () => boolean
  pointerType: () => string
}

type Point = { x: number; y: number }

type Gesture =
  | { kind: "idle" }
  // A press nothing has been sent for yet; on a link the link machine decides a
  // click itself, and `drag` is what a move past the threshold makes of it.
  | { kind: "held"; press: MouseEvent; at: Point; onLink: boolean; drag: "select" | "program" }
  // A press under the modifier, sent to the program; its moves and release
  // follow with the modifier taken off.
  | { kind: "program"; at: Point }
  // A held press that became xterm's selection, or a press that ended while
  // another button stayed down; the program gets no press until every button is up.
  | { kind: "kept" }

// The `MouseEvent.buttons` bit of each `MouseEvent.button`.
const BUTTON_BITS = [1, 4, 2, 8, 16]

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
  // xterm's own Mac test, which can differ from `isMac` on an iPad or iPhone.
  const xtermOption = xtermForcesSelectionWithOption()
  // What the program is sent carries neither the modifier that sent it nor the
  // one xterm would take for forcing its selection.
  const withoutModifier: MouseEventInit = {
    ...(isMac ? { altKey: false } : { shiftKey: false }),
    ...(xtermOption ? { altKey: false } : { shiftKey: false }),
  }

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
    if (isDuxReplay(e)) return
    const othersDown = (e.buttons & ~(BUTTON_BITS[e.button] ?? 0)) !== 0
    // While dux holds, keeps or has sent the main press, every other button is
    // kept from the program, as xterm would report its release with no press.
    if (gesture.kind !== "idle" && othersDown) {
      e.stopPropagation()
      e.preventDefault()
      return
    }
    if (e.button !== 0) return
    finish()
    // A button the program already has keeps this press with the program too.
    if (othersDown || deps.pointerType() === "touch") return
    const screen = term.element?.querySelector(".xterm-screen")
    if (!(e.target instanceof Node) || !screen?.contains(e.target)) return
    const route = mousePressRoute(e, {
      dragSelects: deps.enabled(),
      mouseTracking: term.modes.mouseTrackingMode !== "none",
      isMac,
    })
    if (route === "leave") return
    const at = { x: e.clientX, y: e.clientY }
    const drag = route === "hold" ? "select" : "program"
    if (links.claims(e)) {
      // A click on a link stays the link machine's, so even a press under the
      // modifier waits for the pointer to move before the program gets it.
      arm({ kind: "held", press: e, at, onLink: true, drag })
      return
    }
    e.stopPropagation()
    e.preventDefault()
    if (route === "program") {
      toXterm(replay("mousedown", e, withoutModifier))
      arm({ kind: "program", at })
      return
    }
    // xterm focuses itself on a press it sees; this one it does not see yet.
    term.focus()
    arm({ kind: "held", press: e, at, onLink: false, drag })
  }

  const toProgram = (e: MouseEvent, at: Point) => {
    gesture = { kind: "program", at }
    e.stopImmediatePropagation()
    e.target?.dispatchEvent(replay("mousemove", e, withoutModifier))
  }

  const onMove = (e: MouseEvent) => {
    if (isDuxReplay(e)) return
    if (gesture.kind === "program") {
      toProgram(e, { x: e.clientX, y: e.clientY })
      return
    }
    if (gesture.kind !== "held") return
    const { press, at, onLink, drag } = gesture
    if (Math.hypot(e.clientX - at.x, e.clientY - at.y) < DRAG_THRESHOLD_PX) return
    if (onLink) links.forgetPress()
    if (drag === "program") {
      toXterm(replay("mousedown", press, { ...withoutModifier, buttons: 1 }))
      toProgram(e, { x: e.clientX, y: e.clientY })
      return
    }
    gesture = { kind: "kept" }
    // Forced by xterm's modifier alone (no column selection), as a single click so it runs by
    // character; this move then reaches xterm's selection, which listens from now on.
    const forced = xtermOption ? { altKey: true, shiftKey: false } : { shiftKey: true, altKey: false }
    toXterm(replay("mousedown", press, { ...forced, detail: 1, buttons: 1 }))
  }

  const onRelease = (e: MouseEvent) => {
    if (isDuxReplay(e)) return
    const current = gesture
    if (current.kind === "kept") {
      if (e.buttons === 0) finish()
      return
    }
    if (current.kind === "program") {
      e.stopImmediatePropagation()
      if (e.button !== 0) return
      finish()
      // Sent with no button down, so xterm stops reporting the others' moves.
      e.target?.dispatchEvent(replay("mouseup", e, { ...withoutModifier, buttons: 0 }))
      if (e.buttons !== 0) arm({ kind: "kept" })
      return
    }
    if (e.button !== 0) return
    finish()
    if (current.kind !== "held") return
    if (!current.onLink) {
      // The program gets the click at the cell that was pressed, and a release
      // with no button down, as it was sent no press of the others.
      e.stopImmediatePropagation()
      toXterm(replay("mousedown", current.press, { ...withoutModifier, buttons: 1 }))
      toXterm(replay("mouseup", current.press, { ...withoutModifier, detail: e.detail, buttons: 0 }))
    }
    if (e.buttons !== 0) arm({ kind: "kept" })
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

  // xterm clears its selection for a report in every encoding but the default
  // one, whose reports it does not count as typing; a touch selection stays.
  const reports = term.onBinary(() => {
    if (deps.enabled() && deps.pointerType() !== "touch") term.clearSelection()
  })

  container.addEventListener("mousedown", onPress, true)
  return {
    dispose: () => {
      container.removeEventListener("mousedown", onPress, true)
      reports.dispose()
      finish()
    },
  }
}
