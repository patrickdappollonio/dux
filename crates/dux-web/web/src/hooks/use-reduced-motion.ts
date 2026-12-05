import * as React from "react"

export const REDUCED_MOTION_QUERY = "(prefers-reduced-motion: reduce)"

function subscribe(callback: () => void) {
  // Guard for jsdom, which omits window.matchMedia.
  if (typeof window.matchMedia !== "function") return () => {}
  const mql = window.matchMedia(REDUCED_MOTION_QUERY)
  mql.addEventListener("change", callback)
  return () => mql.removeEventListener("change", callback)
}

function snapshot() {
  if (typeof window.matchMedia !== "function") return false
  return window.matchMedia(REDUCED_MOTION_QUERY).matches
}

/** True when `(prefers-reduced-motion: reduce)` matches, for JS-driven animations. */
export function usePrefersReducedMotion() {
  return React.useSyncExternalStore(subscribe, snapshot, () => false)
}
