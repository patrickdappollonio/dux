// Page-return signals: the browser tab becoming visible again, or the window
// regaining focus.

export function registerPageRevisit(onRevisit: () => void): () => void {
  const hasWindow =
    typeof window !== "undefined" &&
    typeof window.addEventListener === "function"
  const hasDocument =
    typeof document !== "undefined" &&
    typeof document.addEventListener === "function"
  if (!hasWindow && !hasDocument) return () => {}

  const onFocus = () => {
    if (
      typeof document !== "undefined" &&
      document.visibilityState === "hidden"
    ) {
      return
    }
    onRevisit()
  }
  const onVisibility = () => {
    if (document.visibilityState !== "visible") return
    onRevisit()
  }

  if (hasWindow) window.addEventListener("focus", onFocus)
  if (hasDocument) document.addEventListener("visibilitychange", onVisibility)

  return () => {
    if (hasWindow && typeof window.removeEventListener === "function") {
      window.removeEventListener("focus", onFocus)
    }
    if (hasDocument && typeof document.removeEventListener === "function") {
      document.removeEventListener("visibilitychange", onVisibility)
    }
  }
}
