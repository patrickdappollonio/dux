import {
  createContext,
  useCallback,
  useContext,
  useEffect,
  useLayoutEffect,
  useMemo,
  useRef,
  useState,
} from "react"

import { isTruncated } from "@/hooks/use-truncated"

/** Extra clearance (px) beyond exact fit to absorb sub-pixel rounding
 * between layout widths and integer truncation checks at boundaries. */
export const FOLD_SLACK_PX = 8

export type FoldMeasure = {
  truncated: boolean
  /** Natural width of the names; valid only when `!truncated`. */
  namesWidth: number
  rowWidth: number
  /** Control widths including preceding gap in fold order; null if unmeasured. */
  widths: (number | null)[]
}

/** Computes the next fold count from a measurement: folds one more if
 * truncated, else the minimum count that fits names, standing controls, and slack. */
export function nextFoldCount(count: number, m: FoldMeasure): number {
  const n = m.widths.length
  if (m.truncated) return Math.min(count + 1, n)
  // A row with no width is not laid out (hidden, or a page with no layout).
  if (m.rowWidth <= 0) return count
  const width = (i: number) => m.widths[i] ?? Infinity
  let room = m.rowWidth
  for (let i = count; i < n; i++) room += width(i)
  for (let c = 0; c < n; c++) {
    let need = m.namesWidth + FOLD_SLACK_PX
    for (let i = c; i < n; i++) need += width(i)
    if (need <= room) return c
  }
  return n
}

/** Ref-counted lock that freezes folding while a control's popup is open; `acquire()` returns its release. */
export type FoldHold = { acquire: () => () => void }

export const FoldHoldContext = createContext<FoldHold | null>(null)

/** Freezes ancestor header folding while `open` and until the returned settle
 * callback fires (no-op outside `FoldHoldContext`; auto-releases on unmount).
 * @returns Callback for the popup's close-finished event to release after focus hand-back.
 */
export function useFoldHold(open: boolean): () => void {
  const hold = useContext(FoldHoldContext)
  const [lingering, setLingering] = useState(false)
  if (open && !lingering) setLingering(true)
  const held = open || lingering
  useLayoutEffect(() => (hold && held ? hold.acquire() : undefined), [hold, held])
  // Yield one macrotask so the closing popup returns focus to its trigger
  // before folding can unmount that trigger.
  return useCallback(() => {
    setTimeout(() => setLingering(false), 0)
  }, [])
}

/** Progressively folds `items` when `[data-fold-name]` descendants of `rowRef`
 * truncate, re-measuring on resize, font load, zoom, and `watch` changes. */
export function useFoldToFit({
  enabled: wantEnabled,
  items: wantItems,
  watch,
  focusOnFold,
}: {
  enabled: boolean
  /** Control keys in fold order (first folds first). */
  items: readonly string[]
  watch: string
  /** Fallback focus target if a focused control folds. */
  focusOnFold?: React.RefObject<HTMLElement | null>
}): {
  /** True if `item` is folded; false until first measurement. */
  isFolded: (item: string) => boolean
  /** True once initial layout measurement has completed. */
  settled: boolean
  rowRef: React.RefObject<HTMLDivElement | null>
  itemRef: (item: string) => (el: HTMLElement | null) => void
  /** Value for `FoldHoldContext.Provider`. */
  hold: FoldHold
} {
  const holds = useRef(0)
  const [holding, setHolding] = useState(false)
  // Snapshots `items`/`enabled` while a hold is active so prop changes defer
  // re-measurement until all holds release.
  const [applied, setApplied] = useState({
    items: wantItems,
    enabled: wantEnabled,
  })
  const wantLayout = wantItems.join("\u0000")
  const [state, setState] = useState<{ layout: string; count: number | null }>(
    { layout: wantLayout, count: null },
  )
  if (
    !holding &&
    (applied.items.join("\u0000") !== wantLayout ||
      applied.enabled !== wantEnabled)
  ) {
    setApplied({ items: wantItems, enabled: wantEnabled })
    setState({ layout: wantLayout, count: null })
  }
  const items = applied.items
  const enabled = applied.enabled
  const layout = items.join("\u0000")
  const rowRef = useRef<HTMLDivElement | null>(null)
  const elements = useRef(new Map<string, HTMLElement>())
  const widths = useRef(new Map<string, number>())
  const focused = useRef<string | null>(null)
  const [released, setReleased] = useState(0)
  const stale = useRef(false)
  const hold = useMemo<FoldHold>(
    () => ({
      acquire: () => {
        holds.current++
        setHolding(true)
        let live = true
        return () => {
          if (!live) return
          live = false
          holds.current--
          setHolding(holds.current > 0)
          setReleased((n) => n + 1)
        }
      },
    }),
    [],
  )

  const refs = useRef(new Map<string, (el: HTMLElement | null) => void>())
  const itemRef = useCallback((item: string) => {
    let ref = refs.current.get(item)
    if (!ref) {
      ref = (el) => {
        if (el) elements.current.set(item, el)
        else elements.current.delete(item)
      }
      refs.current.set(item, ref)
    }
    return ref
  }, [])

  useLayoutEffect(() => {
    widths.current.clear()
  }, [layout])

  const measure = useCallback(() => {
    const row = rowRef.current
    if (!row || !enabled) return
    const gap = parseFloat(getComputedStyle(row.parentElement ?? row).columnGap)
    focused.current = null
    for (const [item, el] of elements.current) {
      widths.current.set(
        item,
        el.getBoundingClientRect().width + (Number.isFinite(gap) ? gap : 0),
      )
      if (el.contains(document.activeElement)) focused.current = item
    }
    const names = [...row.querySelectorAll<HTMLElement>("[data-fold-name]")]
    const boxes = [...row.children].map((el) => el.getBoundingClientRect())
    const m: FoldMeasure = {
      truncated: names.some(isTruncated),
      namesWidth:
        boxes.length === 0 ? 0 : boxes[boxes.length - 1].right - boxes[0].left,
      rowWidth: row.clientWidth,
      widths: (layout === "" ? [] : layout.split("\u0000")).map(
        (item) => widths.current.get(item) ?? null,
      ),
    }
    if (holds.current > 0) return
    setState((s) => {
      const count = nextFoldCount(s.count ?? 0, m)
      return s.count === count ? s : { ...s, count }
    })
  }, [enabled, layout])

  const count = enabled ? (state.count ?? 0) : 0
  const isFolded = useCallback(
    (item: string) => {
      const index = items.indexOf(item)
      return index !== -1 && index < count
    },
    [items, count],
  )

  // Ahead of the re-measure below, which forgets where focus was once the
  // control holding it is gone.
  useLayoutEffect(() => {
    if (focused.current !== null && isFolded(focused.current)) {
      focused.current = null
      focusOnFold?.current?.focus()
    }
  }, [isFolded, focusOnFold])

  // Temporarily unfolds all controls (`count: null`) so stale cached widths re-measure.
  const remeasureAll = useCallback(() => {
    if (holds.current > 0) {
      stale.current = true
      return
    }
    stale.current = false
    widths.current.clear()
    setState((s) => (s.count === null ? s : { ...s, count: null }))
  }, [])

  useLayoutEffect(() => {
    if (released > 0 && holds.current === 0 && stale.current) remeasureAll()
  }, [released, remeasureAll])

  useLayoutEffect(
    () => measure(),
    [measure, watch, state.count, state.layout, released],
  )

  useEffect(() => {
    const row = rowRef.current
    if (!row || typeof ResizeObserver === "undefined") return
    const observer = new ResizeObserver(measure)
    observer.observe(row)
    return () => observer.disconnect()
  }, [measure])

  // Browser zoom shifts text/control widths; detect it via devicePixelRatio changes.
  useEffect(() => {
    let ratio = window.devicePixelRatio
    const onResize = () => {
      if (window.devicePixelRatio === ratio) return
      ratio = window.devicePixelRatio
      remeasureAll()
    }
    window.addEventListener("resize", onResize)
    return () => window.removeEventListener("resize", onResize)
  }, [remeasureAll])

  // Web fonts finishing load can alter text widths without resizing the row.
  useEffect(() => {
    const fonts = typeof document === "undefined" ? undefined : document.fonts
    if (!fonts?.addEventListener) return
    fonts.addEventListener("loadingdone", remeasureAll)
    return () => fonts.removeEventListener("loadingdone", remeasureAll)
  }, [remeasureAll])

  return {
    isFolded,
    settled: !enabled || state.count !== null,
    rowRef,
    itemRef,
    hold,
  }
}
