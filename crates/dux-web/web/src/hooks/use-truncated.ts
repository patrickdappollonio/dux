import { useCallback, useEffect, useRef, useState } from "react"

/** Reports whether `el`'s text overflows horizontally, using a 1px tolerance
 *  for sub-pixel rounding between `scrollWidth` and `clientWidth`. */
export function isTruncated(el: HTMLElement): boolean {
  return el.scrollWidth - el.clientWidth > 1
}

/** Tracks whether the attached element's text is horizontally truncated,
 *  re-measuring on resize and when `watch` changes. */
export function useIsTruncated<T extends HTMLElement = HTMLElement>(
  // Pass the rendered text so overflow re-measures when content grows
  // without changing the element's box size.
  watch?: unknown,
): { ref: (node: T | null) => void; truncated: boolean } {
  const [truncated, setTruncated] = useState(false)
  const nodeRef = useRef<T | null>(null)

  const measure = useCallback(() => {
    const el = nodeRef.current
    setTruncated(el ? isTruncated(el) : false)
  }, [])

  const ref = useCallback(
    (node: T | null) => {
      nodeRef.current = node
      measure()
    },
    [measure],
  )

  useEffect(() => {
    measure()
    const el = nodeRef.current
    if (!el || typeof ResizeObserver === "undefined") return
    const observer = new ResizeObserver(measure)
    observer.observe(el)
    return () => observer.disconnect()
  }, [measure, watch])

  return { ref, truncated }
}
