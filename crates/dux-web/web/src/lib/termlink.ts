// Replays non-bubbling mouse events at `.xterm-screen` so xterm's Linkifier
// resolves/activates OSC 8 links without triggering `Terminal.element` listeners.

import { markDuxReplay } from "./termreplay"

/** The screen element xterm binds its Linkifier to, or null when not open. */
export function linkifierElement(root: HTMLElement | null | undefined): HTMLElement | null {
  return root?.querySelector<HTMLElement>(".xterm-screen") ?? null
}

const probes = new WeakSet<Event>()

/** Whether `event` is the release of `activateLinkAtPoint`'s tap, the one link
 * activation xterm makes that dux asked for while a program tracks the mouse. */
export function isLinkProbe(event: Event): boolean {
  return probes.has(event)
}

/** Replays a primary tap at `.xterm-screen` and returns whether `activations()`
 * incremented during press/release (`button: 0`, `detail: 1` for `linkActivateAction`). */
export function activateLinkAtPoint(
  screen: HTMLElement | null,
  clientX: number,
  clientY: number,
  activations: () => number,
): boolean {
  if (!screen) return false
  const mouse = linkMouseEvent(clientX, clientY)
  // `mousedown` arms the Linkifier's press/release pair so `mouseup` activates.
  primeLinkHover(screen, clientX, clientY)
  // Sample around press/release only so neither `mouseleave` reset can count.
  const before = activations()
  screen.dispatchEvent(mouse("mousedown", 1))
  const release = mouse("mouseup", 0)
  probes.add(release)
  screen.dispatchEvent(release)
  const activated = activations() > before
  // Clears the hover underline, cursor, and Linkifier cache after the tap.
  screen.dispatchEvent(mouse("mouseleave", 0))
  return activated
}

// Tagged with `markDuxReplay` because the capture-phase link intercept runs
// even for `bubbles: false` events; omits `view` as xterm uses clientX/clientY.
function linkMouseEvent(clientX: number, clientY: number) {
  return (type: string, buttons: number, x = clientX, y = clientY) =>
    markDuxReplay(
      new MouseEvent(type, {
        bubbles: false,
        cancelable: true,
        clientX: x,
        clientY: y,
        button: 0,
        buttons,
        detail: 1,
      }),
    )
}

/** Synchronously primes xterm's Linkifier at `(clientX, clientY)` via
 * non-bubbling events on `.xterm-screen` so 1003 any-motion apps see no reports. */
export function primeLinkHover(
  screen: HTMLElement | null,
  clientX: number,
  clientY: number,
): void {
  if (!screen) return
  const mouse = linkMouseEvent(clientX, clientY)
  // Reset hover state first so a point off any cell does not keep a stale link.
  screen.dispatchEvent(mouse("mouseleave", 0))
  // Prime a different in-bounds cell because xterm's Linkifier reruns providers
  // only when the pointer cell changes. This makes repeated taps resolve again.
  const rect = screen.getBoundingClientRect()
  const primeX =
    clientX >= rect.left + rect.width / 2 ? rect.left + 1 : rect.right - 1
  screen.dispatchEvent(mouse("mousemove", 0, primeX, clientY))
  screen.dispatchEvent(mouse("mousemove", 0))
}

export interface TerminalTapOutcome {
  /** Forward the tap to a mouse-tracking app as a replayed click. */
  forwardClick: boolean
  /** Move focus to the compose textarea (which raises the soft keyboard). */
  focusCompose: boolean
}

export interface TerminalTapContext {
  /** A link under the finger was opened by `activateLinkAtPoint`. */
  linkActivated: boolean
  /** The app in the PTY has mouse reporting on (`mouseTrackingMode !== "none"`). */
  mouseTracking: boolean
}

/** Suppresses both mouse forwarding and compose focus when a tap opened a link,
 * so remote apps do not double-open and the soft keyboard stays down. */
export function terminalTapAction(ctx: TerminalTapContext): TerminalTapOutcome {
  return {
    forwardClick: ctx.mouseTracking && !ctx.linkActivated,
    focusCompose: !ctx.linkActivated,
  }
}
