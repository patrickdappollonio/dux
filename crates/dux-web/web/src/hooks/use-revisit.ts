import { useEffect, useRef } from "react"

/** Runs `onRevisit` when the window regains focus or the document becomes visible. */
export function useRevisit(onRevisit: () => void): void {
  const handlerRef = useRef(onRevisit)
  useEffect(() => {
    handlerRef.current = onRevisit
  })
  useEffect(() => {
    const fire = () => handlerRef.current()
    const onVisibility = () => {
      if (document.visibilityState === "visible") fire()
    }
    window.addEventListener("focus", fire)
    document.addEventListener("visibilitychange", onVisibility)
    return () => {
      window.removeEventListener("focus", fire)
      document.removeEventListener("visibilitychange", onVisibility)
    }
  }, [])
}
