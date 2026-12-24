import {
  useLayoutEffect,
  useState,
  type ClipboardEvent as ReactClipboardEvent,
  type RefObject,
} from "react"

import {
  gridSpan,
  itemLetterSpacing,
  rowSpans,
  runMissesCells,
  singleItems,
  type OverlayRow,
} from "@/lib/termSelectOverlay"

import type { SelectSnapshot } from "./useSelectTextMode"

/** What the browser's layout decided per row: each item's letter-spacing, and
 * whether a run missed its cells so the row is drawn as single items. */
interface RowFit {
  spacing: number[]
  single: boolean
}

/** Invisible real text over the terminal's screen, so the device's own
 * selection, handles and Copy work on what the canvas shows. */
export function SelectTextOverlay({
  snapshot,
  rootRef,
  onCopy,
}: {
  snapshot: SelectSnapshot
  rootRef: RefObject<HTMLDivElement | null>
  onCopy: (event: ReactClipboardEvent<HTMLDivElement>) => void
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
  // items before the first paint.
  useLayoutEffect(() => {
    const root = rootRef.current
    if (!root) return
    const ratio = window.devicePixelRatio || 1
    const measured = rows.map((row, r): RowFit => {
      const rowEl = root.children[r]
      const spacing: number[] = []
      let single = false
      row.items.forEach((item, i) => {
        const el = rowEl?.children[i]
        if (!(el instanceof HTMLElement)) return
        const bare = el.getBoundingClientRect().width
        spacing[i] = itemLetterSpacing(item, bare, pitch.cellWidth)
        el.style.letterSpacing = `${spacing[i]}px`
        if (item.kind !== "run") return
        const spaced = el.getBoundingClientRect().width
        single ||= runMissesCells(spaced, item.cells, pitch.cellWidth, ratio)
      })
      return { spacing, single }
    })
    setFitted({ rows, pitch, fits: measured })
  }, [rows, pitch, rootRef])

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
  // Until the row is measured its items are as wide as their text.
  return (
    <div data-row={index} style={{ top: span.start, height: span.size }}>
      {shown.items.map((item, i) => {
        const spacing = fit && !fit.single ? fit.spacing[i] : undefined
        return (
          <span
            key={`${fit?.single ? "s" : "r"}${item.col}`}
            data-kind={item.kind}
            data-col={item.col}
            data-cells={item.cells}
            style={
              fit === undefined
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
