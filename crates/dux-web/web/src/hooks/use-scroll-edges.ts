import * as React from "react"

export interface ScrollMetrics {
  scrollTop: number
  scrollHeight: number
  clientHeight: number
}

/** Overflow edge flags and gutter scrollbar width in px (0 if absent or overlay). */
export interface ScrollEdges {
  moreAbove: boolean
  moreBelow: boolean
  scrollbar: number
}

/** True when scrolled past the top edge (> 1px tolerance for fractional DPR offsets). */
export function hasMoreAbove(m: ScrollMetrics): boolean {
  return m.scrollTop > 1
}

/** True when content overflows below (> 1px tolerance for fractional DPR rounding). */
export function hasMoreBelow(m: ScrollMetrics): boolean {
  return m.scrollHeight - m.clientHeight - m.scrollTop > 1
}

const NO_EDGES: ScrollEdges = { moreAbove: false, moreBelow: false, scrollbar: 0 }

function readEdges(el: HTMLElement): ScrollEdges {
  return {
    moreAbove: hasMoreAbove(el),
    moreBelow: hasMoreBelow(el),
    scrollbar: Math.max(0, Math.round(el.offsetWidth - el.clientWidth - el.clientLeft * 2)),
  }
}

function keepIfSame(prev: ScrollEdges, next: ScrollEdges): ScrollEdges {
  return prev.moreAbove === next.moreAbove &&
    prev.moreBelow === next.moreBelow &&
    prev.scrollbar === next.scrollbar
    ? prev
    : next
}

/** Tracks overflow edges and scrollbar width for `node` via scroll, resize,
 * and direct-child mutations (degrades without `ResizeObserver`). */
export function useScrollEdgesOf(node: HTMLElement | null): ScrollEdges {
  const [edges, setEdges] = React.useState<ScrollEdges>(NO_EDGES)

  React.useLayoutEffect(() => {
    if (node === null) return
    const el = node
    const measure = () => setEdges((prev) => keepIfSame(prev, readEdges(el)))
    measure()

    const resize =
      typeof ResizeObserver === "function" ? new ResizeObserver(measure) : null
    const observeChildren = () => {
      if (resize === null) return
      resize.disconnect()
      resize.observe(el)
      for (const child of el.children) resize.observe(child)
    }
    observeChildren()
    const mutations = new MutationObserver(() => {
      observeChildren()
      measure()
    })
    mutations.observe(el, { childList: true })
    el.addEventListener("scroll", measure, { passive: true })
    return () => {
      el.removeEventListener("scroll", measure)
      mutations.disconnect()
      resize?.disconnect()
    }
  }, [node])

  return node === null ? NO_EDGES : edges
}
