import {
  useLayoutEffect,
  useState,
  type ClipboardEvent as ReactClipboardEvent,
  type RefObject,
} from "react"

import {
  gridSpan,
  runLetterSpacing,
  runMissesCells,
  singleItems,
  type OverlayRow,
} from "@/lib/termSelectOverlay"

import type { SelectSnapshot } from "./useSelectTextMode"

/** What the browser's layout decided per row: each run's letter-spacing, and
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
  const [fits, setFits] = useState<RowFit[] | null>(null)

  // Each run is measured bare, spaced out to its cells and measured again; a row
  // whose run still misses is redrawn as single items before the first paint.
  useLayoutEffect(() => {
    const root = rootRef.current
    if (!root) return
    const ratio = window.devicePixelRatio || 1
    const measured = rows.map((row, r): RowFit => {
      const rowEl = root.children[r]
      const spacing: number[] = []
      const single = row.items.some((item, i) => {
        const el = rowEl?.children[i]
        if (item.kind !== "run" || !(el instanceof HTMLElement)) return false
        spacing[i] = runLetterSpacing(el.getBoundingClientRect().width, item.cells, pitch.cellWidth)
        el.style.letterSpacing = `${spacing[i]}px`
        return runMissesCells(el.getBoundingClientRect().width, item.cells, pitch.cellWidth, ratio)
      })
      return { spacing, single }
    })
    setFits(measured)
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
  return (
    <div data-row={index} style={{ top: span.start, height: span.size }}>
      {shown.items.map((item, i) => {
        const x = gridSpan(item.col, item.cells, pitch.cellWidth)
        const spacing = fit && !fit.single ? fit.spacing[i] : undefined
        return (
          <span
            key={`${fit?.single ? "s" : "r"}${item.col}`}
            data-kind={item.kind}
            data-col={item.col}
            data-cells={item.cells}
            style={
              item.kind === "run"
                ? {
                    left: x.start,
                    letterSpacing: spacing === undefined ? undefined : `${spacing}px`,
                  }
                : { left: x.start, width: x.size }
            }
          >
            {item.text}
          </span>
        )
      })}
    </div>
  )
}
