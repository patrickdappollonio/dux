import type { Terminal } from "@xterm/xterm"

import {
  linkActivateAction,
  type LinkActivateEvent,
  linkPressAction,
  linkReleaseOpens,
} from "@/lib/termkeys"
import { isInGateLayer, onGateUp } from "@/lib/gateLayer"
import { isLinkProbe, linkifierElement, primeLinkHover } from "@/lib/termlink"
import { isDuxReplay } from "@/lib/termreplay"

import { DRAG_THRESHOLD_PX } from "./constants"
import { raiseLinkForwardHint } from "./pageSessionHints"

export type LinkPressDeps = {
  // Read live so toggling capabilities.hyperlinks does not recreate the terminal.
  hyperlinks: () => boolean
  /// Which chord is the force-forward hatch: Cmd on a Mac, Ctrl elsewhere.
  isMac: boolean
  // `ui.drag_selects_text`, read live like `hyperlinks`.
  dragSelects: () => boolean
}

export type LinkPress = {
  // Passed to the Terminal constructor; hover/leave are xterm's only public way
  // to learn which OSC 8 link sits under the pointer.
  linkHandler: {
    activate: (event: MouseEvent, uri: string) => void
    hover: (event: unknown, uri: string) => void
    leave: () => void
  }
  // Must be called immediately after constructing Terminal with linkHandler.
  setTerminal: (term: Terminal) => void
  attach: (container: Element) => void
  // Monotonic count of opened links, read by the touch tap probe.
  activations: () => number
  // Whether this machine swallows the press `event` on a link, the same answer
  // before its own listener has run as after.
  claims: (event: MouseEvent) => boolean
  // Drops the swallowed press, so its release opens nothing (the press became a drag).
  forgetPress: () => void
  dispose: () => void
}

export function createLinkPress(deps: LinkPressDeps): LinkPress {
  const isMac = deps.isMac
  let linkActivations = 0
  let hoveredLinkUri: string | null = null
  let terminal: Terminal | null = null
  let container: Element | null = null
  const term = (): Terminal => {
    if (terminal === null) throw new Error("link machine used before its terminal")
    return terminal
  }

  const openLink = (ev: LinkActivateEvent, uri: string): boolean => {
    const action = linkActivateAction(ev, {
      hyperlinks: deps.hyperlinks(),
      uri,
      mouseTracking: term().modes.mouseTrackingMode !== "none",
      isMac,
      dragSelects: deps.dragSelects(),
    })
    if (action !== "open") return false
    window.open(uri, "_blank", "noopener,noreferrer")
    linkActivations++
    return true
  }

  // Under mouse tracking, xterm binds drag/release reporters inside mousedown,
  // so swallowing mousedown in capture phase suppresses the whole report pair.
  let inFlight: { uri: string; x: number; y: number; open: boolean } | null = null
  // Where the last main-button press was, so a release xterm activates a link
  // on after a drag opens nothing.
  let lastPress: { x: number; y: number } | null = null
  type Claim = { uri: string; open: boolean }
  // Decided once per press, as priming the hover replays events at the screen
  // and the drag selection asks too.
  const claimed = new WeakMap<MouseEvent, Claim | null>()
  const claimFor = (e: MouseEvent): Claim | null => {
    const known = claimed.get(e)
    if (known !== undefined) return known
    const claim = decideClaim(e)
    claimed.set(e, claim)
    return claim
  }
  const decideClaim = (e: MouseEvent): Claim | null => {
    if (isDuxReplay(e) || e.button !== 0) return null
    if (term().modes.mouseTrackingMode === "none") return null
    // With a plain drag selecting, a press made while another button is down
    // goes to the program with that button.
    if (deps.dragSelects() && (e.buttons & ~1) !== 0) return null
    // Resolve hover synchronously at press time: the buffer may have scrolled
    // under a still pointer, or this click may precede any mousemove.
    primeLinkHover(linkifierElement(term().element), e.clientX, e.clientY)
    const uri = hoveredLinkUri
    const decision = linkPressAction(
      {
        button: e.button,
        detail: e.detail,
        ctrlKey: e.ctrlKey,
        metaKey: e.metaKey,
        shiftKey: e.shiftKey,
        altKey: e.altKey,
      },
      {
        hoveredUri: uri,
        mouseTracking: true,
        hyperlinks: deps.hyperlinks(),
        isMac,
        dragSelects: deps.dragSelects(),
      },
    )
    if (!decision.suppress || uri === null) return null
    return { uri, open: decision.open }
  }
  let outsideReleaseWatch: ((e: MouseEvent) => void) | null = null
  let stopGateReset: (() => void) | null = null
  const disarmOutsideRelease = () => {
    if (!outsideReleaseWatch) return
    document.removeEventListener("mouseup", outsideReleaseWatch, true)
    outsideReleaseWatch = null
  }
  // Clears inFlight on a mouseup outside the pane without stopping propagation,
  // because xterm never attached a document reporter for a swallowed press.
  const armOutsideRelease = () => {
    disarmOutsideRelease()
    const watch = (e: MouseEvent) => {
      if (isInGateLayer(e.target)) return
      // Ignore chorded non-primary releases while the primary button is held.
      if (e.button !== 0) return
      disarmOutsideRelease()
      // Leave in-pane releases for onLinkReleaseCapture, which runs after document capture.
      if (e.target instanceof Node && container?.contains(e.target)) return
      inFlight = null
    }
    outsideReleaseWatch = watch
    document.addEventListener("mouseup", watch, true)
  }
  const onLinkPressCapture = (e: MouseEvent) => {
    if (isDuxReplay(e)) return
    // Return before clearing inFlight so a chorded non-primary press keeps the left press paired.
    if (e.button !== 0) return
    lastPress = { x: e.clientX, y: e.clientY }
    // Reset any prior in-flight press in case its mouseup was never delivered.
    inFlight = null
    disarmOutsideRelease()
    const claim = claimFor(e)
    if (claim === null) return
    e.stopPropagation()
    // Mirror xterm's skipped mousedown preventDefault() so dragging does not select DOM text.
    e.preventDefault()
    inFlight = { uri: claim.uri, x: e.clientX, y: e.clientY, open: claim.open }
    armOutsideRelease()
    // Swallowing mousedown skips xterm's focus(), so focus the terminal here.
    term().focus()
  }
  const onLinkReleaseCapture = (e: MouseEvent) => {
    if (isDuxReplay(e)) return
    // Ignore chorded non-primary releases so they reach xterm and leave the left press paired.
    if (e.button !== 0) return
    const press = inFlight
    if (!press) return
    inFlight = null
    disarmOutsideRelease()
    // Suppress the release paired with a swallowed press so the app sees no orphan mouseup.
    e.stopPropagation()
    const withinDragThreshold =
      Math.hypot(e.clientX - press.x, e.clientY - press.y) < DRAG_THRESHOLD_PX
    // Re-resolve hover only after a drag to avoid an extra hover dispatch on plain clicks.
    let releaseUri: string | null = press.uri
    if (!withinDragThreshold) {
      primeLinkHover(linkifierElement(term().element), e.clientX, e.clientY)
      releaseUri = hoveredLinkUri
    }
    if (
      !linkReleaseOpens({
        open: press.open,
        withinDragThreshold,
        releaseUri,
        pressedUri: press.uri,
      })
    ) {
      return
    }
    const opened = openLink(
      {
        button: e.button,
        detail: e.detail,
        ctrlKey: e.ctrlKey,
        metaKey: e.metaKey,
        shiftKey: e.shiftKey,
        altKey: e.altKey,
      },
      press.uri,
    )
    if (opened) raiseLinkForwardHint(isMac)
  }
  return {
    linkHandler: {
      activate: (event, uri) => {
        // Under tracking this machine opens every link click and xterm misses those presses, so
        // its own activation pairs a release with an older press; only the touch probe opens here.
        if (isLinkProbe(event)) {
          openLink(event, uri)
          return
        }
        if (term().modes.mouseTrackingMode !== "none") return
        // xterm opens a link whose press and release are both on it; a drag
        // between them is a selection.
        const dragged =
          lastPress !== null &&
          Math.hypot(event.clientX - lastPress.x, event.clientY - lastPress.y) >= DRAG_THRESHOLD_PX
        if (dragged) return
        openLink(event, uri)
      },
      hover: (_event, uri) => {
        hoveredLinkUri = uri
      },
      leave: () => {
        hoveredLinkUri = null
      },
    },
    setTerminal: (t) => {
      terminal = t
    },
    attach: (el) => {
      container = el
      // A press the gate interrupts is forgotten, so a release after the next
      // sign-in cannot pair with it and open a link nobody clicked.
      stopGateReset?.()
      stopGateReset = onGateUp(() => {
        inFlight = null
        disarmOutsideRelease()
      })
      el.addEventListener("mousedown", onLinkPressCapture as EventListener, true)
      el.addEventListener("mouseup", onLinkReleaseCapture as EventListener, true)
    },
    activations: () => linkActivations,
    claims: (e) => claimFor(e) !== null,
    forgetPress: () => {
      inFlight = null
      disarmOutsideRelease()
    },
    dispose: () => {
      container?.removeEventListener(
        "mousedown",
        onLinkPressCapture as EventListener,
        true,
      )
      container?.removeEventListener(
        "mouseup",
        onLinkReleaseCapture as EventListener,
        true,
      )
      container = null
      disarmOutsideRelease()
      stopGateReset?.()
      stopGateReset = null
    },
  }
}
