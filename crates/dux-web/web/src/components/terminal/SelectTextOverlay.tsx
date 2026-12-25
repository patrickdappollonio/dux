import {
  useEffect,
  useLayoutEffect,
  useState,
  type ClipboardEvent as ReactClipboardEvent,
  type DragEvent as ReactDragEvent,
  type MouseEvent as ReactMouseEvent,
  type RefObject,
} from "react"

import {
  gridSpan,
  itemColumn,
  itemLetterSpacing,
  rowSpans,
  runMissesCells,
  singleItems,
  type OverlayRow,
} from "@/lib/termSelectOverlay"

import type { SelectSnapshot } from "./useSelectTextMode"

/** What the browser's layout decided per row: whether a run missed its cells
 * so the row is drawn as single items, and the letter-spacing of each item
 * drawn, null while a row just redrawn as single items waits to be measured. */
interface RowFit {
  single: boolean
  spacing: number[] | null
}

/** Invisible real text over the terminal's screen, so the device's own
 * selection, handles and Copy work on what the canvas shows. */
export function SelectTextOverlay({
  snapshot,
  rootRef,
  onCopy,
  onDragStart,
  onMouseDown,
}: {
  snapshot: SelectSnapshot
  rootRef: RefObject<HTMLDivElement | null>
  onCopy: (event: ReactClipboardEvent<HTMLDivElement>) => void
  onDragStart: (event: ReactDragEvent<HTMLDivElement>) => void
  onMouseDown: (event: ReactMouseEvent<HTMLDivElement>) => void
}) {
  const { rows, pitch, box } = snapshot
  // Kept with the screen it was measured on, so a new screen is drawn bare and
  // measured again rather than at the old screen's widths.
  const [fitted, setFitted] = useState<{
    rows: OverlayRow[]
    pitch: SelectSnapshot["pitch"]
    fits: RowFit[]
  } | null>(null)
  const fits = fitted?.rows === rows && fitted.pitch === pitch ? fitted.fits : null

  // Each item is measured bare, at the width of its own text, spaced out to its
  // cells and measured again; a row whose run still misses is redrawn as single
  // items, which are measured bare and spaced in turn, all before the first paint.
  useLayoutEffect(() => {
    const root = rootRef.current
    if (!root) return
    if (fits?.every((fit) => fit.spacing !== null)) return
    const ratio = window.devicePixelRatio || 1
    const measured = rows.map((row, r): RowFit => {
      const prior = fits?.[r]
      if (prior && prior.spacing !== null) return prior
      const shown = prior?.single ? singleItems(row) : row
      const rowEl = root.children[r]
      const spacing: number[] = []
      let misses = false
      shown.items.forEach((item, i) => {
        const el = rowEl?.children[i]
        if (!(el instanceof HTMLElement)) return
        const bare = el.getBoundingClientRect().width
        spacing[i] = itemLetterSpacing(item, bare, pitch.cellWidth)
        if (item.kind !== "run") return
        el.style.letterSpacing = `${spacing[i]}px`
        const spaced = el.getBoundingClientRect().width
        misses ||= runMissesCells(spaced, item.cells, pitch.cellWidth, ratio)
      })
      if (prior?.single) return { single: true, spacing }
      return misses ? { single: true, spacing: null } : { single: false, spacing }
    })
    setFitted({ rows, pitch, fits: measured })
  }, [rows, pitch, rootRef, fits])

  // A font that finishes loading after the items were measured changes their
  // widths, so the screen is drawn bare and measured again.
  useEffect(() => {
    const fonts = document.fonts
    if (!fonts) return
    const remeasure = () => setFitted(null)
    fonts.addEventListener("loadingdone", remeasure)
    return () => fonts.removeEventListener("loadingdone", remeasure)
  }, [])

  return (
    <div
      ref={rootRef}
      data-testid="select-text-overlay"
      data-viewport-y={snapshot.viewportY}
      className="dux-select-text"
      style={{
        left: box.left,
        top: box.top,
        width: box.width,
        height: box.height,
        fontFamily: snapshot.fontFamily,
        fontSize: `${snapshot.fontSize}px`,
        lineHeight: `${pitch.cellHeight}px`,
      }}
      onCopy={onCopy}
      onDragStart={onDragStart}
      onMouseDown={onMouseDown}
    >
      {rows.map((row, r) => (
        <OverlayRowView key={r} index={r} row={row} fit={fits?.[r]} pitch={pitch} />
      ))}
    </div>
  )
}

function OverlayRowView({
  index,
  row,
  fit,
  pitch,
}: {
  index: number
  row: OverlayRow
  fit: RowFit | undefined
  pitch: SelectSnapshot["pitch"]
}) {
  const shown = fit?.single ? singleItems(row) : row
  const span = gridSpan(index, 1, pitch.cellHeight)
  const spans = rowSpans(shown, pitch.cellWidth)
  const end = gridSpan(0, itemColumn(shown, shown.items.length, 0), pitch.cellWidth).size
  // Until the row is measured its items are as wide as their text. WebKit paints a
  // selected row's highlight to the end of its content box, so that box ends at the
  // last item; padding out to the screen's right edge keeps a press past it on the row.
  return (
    <div
      data-row={index}
      style={{
        top: span.start,
        height: span.size,
        width: "max-content",
        paddingRight: `calc(100% - ${end}px)`,
      }}
    >
      {shown.items.map((item, i) => {
        const spacing = fit?.spacing?.[i]
        return (
          <span
            key={`${fit?.single ? "s" : "r"}${item.col}`}
            data-kind={item.kind}
            data-col={item.col}
            data-cells={item.cells}
            style={
              fit?.spacing == null
                ? undefined
                : {
                    marginLeft: spans[i].gap === 0 ? undefined : spans[i].gap,
                    width: spans[i].width,
                    letterSpacing: spacing === undefined ? undefined : `${spacing}px`,
                  }
            }
          >
            {item.text}
          </span>
        )
      })}
    </div>
  )
}
