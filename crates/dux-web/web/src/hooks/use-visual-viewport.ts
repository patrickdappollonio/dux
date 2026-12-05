import { useSyncExternalStore } from "react"

function subscribe(onChange: () => void): () => void {
  const vv = window.visualViewport
  if (!vv) return () => {}
  // Resize fires when the keyboard opens or closes; scroll fires when the visual
  // viewport pans, which also changes the usable height, so both re-snapshot.
  vv.addEventListener("resize", onChange)
  vv.addEventListener("scroll", onChange)
  return () => {
    vv.removeEventListener("resize", onChange)
    vv.removeEventListener("scroll", onChange)
  }
}

function getSnapshot(): number | null {
  const vv = window.visualViewport
  return vv ? Math.round(vv.height) : null
}

function getServerSnapshot(): number | null {
  return null
}

/** Current visual viewport height in px (tracks mobile soft-keyboard resizing),
 *  or `null` when `window.visualViewport` is unavailable. */
export function useVisualViewportHeight(): number | null {
  return useSyncExternalStore(subscribe, getSnapshot, getServerSnapshot)
}
