// Helpers for document capture listeners while the auth gate covers the mounted app.
// Use `outsideGate` to ignore gate events without stopping propagation, and `onGateUp` to reset in-flight gestures.

import { authPaused, subscribeAuth } from "./authGate"

export const GATE_LAYER_ATTR = "data-auth-gate-layer"

export function isInGateLayer(target: EventTarget | null): boolean {
  return target instanceof Element && target.closest(`[${GATE_LAYER_ATTR}]`) !== null
}

export function outsideGate<E extends Event>(listener: (event: E) => void): (event: E) => void {
  return (event: E) => {
    if (isInGateLayer(event.target)) return
    listener(event)
  }
}

export function onGateUp(reset: () => void): () => void {
  let up = authPaused()
  return subscribeAuth(() => {
    const now = authPaused()
    if (now && !up) reset()
    up = now
  })
}
