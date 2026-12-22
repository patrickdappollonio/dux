// Replays DOM mouse events so xterm handles cell math, protocol gating, and
// encoding (xterm exposes no encoding getter; X10 reports arrive on `onBinary`).

import { isDuxReplay, markDuxReplay } from "./termreplay"

/** Which node an event has to be dispatched at to reach xterm's handler. */
export type MouseReplayTarget = "element" | "document"

export interface MouseReplayStep {
  type: "mousedown" | "mouseup" | "wheel"
  target: MouseReplayTarget
  /** `MouseEvent.button`: 0 is the left button. */
  button: number
  /** `MouseEvent.buttons`: the bitmask of buttons still held. */
  buttons: number
  /** Wheel steps only; negative reveals older output, matching `scrollLines`. */
  deltaY?: number
}

/** Single-finger tap steps; xterm's `mousedown` arms a document-level `mouseup`
 * listener, so the release targets `document`. */
export function tapReplaySteps(): MouseReplayStep[] {
  return [
    { type: "mousedown", target: "element", button: 0, buttons: 1 },
    { type: "mouseup", target: "document", button: 0, buttons: 0 },
  ]
}

/** One wheel step per notch, signed like `scrollLines` (negative = older);
 * `deltaY` is ±1 because xterm reads only its sign under line `deltaMode`. */
export function wheelReplaySteps(notches: number): MouseReplayStep[] {
  const count = Math.abs(Math.trunc(notches))
  if (count === 0) return []
  const deltaY = notches < 0 ? -1 : 1
  return Array.from({ length: count }, () => ({
    type: "wheel" as const,
    target: "element" as const,
    button: 0,
    buttons: 0,
    deltaY,
  }))
}

/** xterm's `mouseTrackingMode` names for the protocols that report the wheel. */
const WHEEL_REPORTING_MODES: ReadonlySet<string> = new Set([
  "vt200",
  "drag",
  "any",
])

/** Call from xterm's custom wheel handler: xterm reports one wheel step per
 * event however far it would scroll, so a person's step is replayed until the
 * program gets `times` reports. dux's own replays are left at one. */
export function repeatReportedWheel(
  ev: WheelEvent,
  element: HTMLElement | null | undefined,
  mouseTrackingMode: string,
  times: number,
): void {
  if (
    !element ||
    isDuxReplay(ev) ||
    !WHEEL_REPORTING_MODES.has(mouseTrackingMode)
  ) {
    return
  }
  for (let i = 1; i < times; i++) {
    const copy = new WheelEvent("wheel", {
      bubbles: true,
      cancelable: true,
      clientX: ev.clientX,
      clientY: ev.clientY,
      screenX: ev.screenX,
      screenY: ev.screenY,
      deltaX: ev.deltaX,
      deltaY: ev.deltaY,
      deltaZ: ev.deltaZ,
      deltaMode: ev.deltaMode,
      ctrlKey: ev.ctrlKey,
      altKey: ev.altKey,
      shiftKey: ev.shiftKey,
      metaKey: ev.metaKey,
    })
    element.dispatchEvent(markDuxReplay(copy))
  }
}

/** Client-coordinate center of `rect` (used when a page scroll has no touch point). */
export function rectCenter(rect: {
  left: number
  top: number
  width: number
  height: number
}): { clientX: number; clientY: number } {
  return {
    clientX: rect.left + rect.width / 2,
    clientY: rect.top + rect.height / 2,
  }
}

/** Dispatches replay steps at `Terminal.element` (no-op if null), tagged with
 * `markDuxReplay` so the capture-phase link intercept ignores them. */
export function dispatchMouseReplay(
  element: HTMLElement | null | undefined,
  steps: readonly MouseReplayStep[],
  clientX: number,
  clientY: number,
): void {
  if (!element) return
  const doc = element.ownerDocument
  for (const step of steps) {
    const target: EventTarget = step.target === "document" ? doc : element
    const init = {
      bubbles: true,
      cancelable: true,
      clientX,
      clientY,
      button: step.button,
      buttons: step.buttons,
      detail: 1,
    }
    const event =
      step.type === "wheel"
        ? new WheelEvent("wheel", {
            ...init,
            deltaY: step.deltaY ?? 0,
            deltaMode: 1, // WheelEvent.DOM_DELTA_LINE
          })
        : new MouseEvent(step.type, init)
    target.dispatchEvent(markDuxReplay(event))
  }
}

/** Encodes xterm `onBinary` code units as raw bytes (`TextEncoder` would
 * UTF-8-encode high bytes such as X10 mouse `col + 32` into two bytes). */
export function latin1Bytes(data: string): Uint8Array {
  const out = new Uint8Array(data.length)
  for (let i = 0; i < data.length; i++) {
    out[i] = data.charCodeAt(i) & 0xff
  }
  return out
}
