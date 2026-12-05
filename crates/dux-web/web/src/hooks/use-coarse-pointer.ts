import * as React from "react"

// Intentionally not narrowed with any-pointer/hover: Android phones report
// any-pointer: fine and styluses report hover, which would exclude touch devices.
const COARSE_POINTER_QUERY = "(pointer: coarse)"

function subscribe(callback: () => void) {
  // Guard for jsdom, which omits window.matchMedia.
  if (typeof window.matchMedia !== "function") return () => {}
  const mql = window.matchMedia(COARSE_POINTER_QUERY)
  mql.addEventListener("change", callback)
  return () => mql.removeEventListener("change", callback)
}

function snapshot() {
  if (typeof window.matchMedia !== "function") return false
  return window.matchMedia(COARSE_POINTER_QUERY).matches
}

/** True when the primary pointer matches `(pointer: coarse)`, independent of viewport width. */
export function useIsCoarsePointer() {
  return React.useSyncExternalStore(subscribe, snapshot, () => false)
}
