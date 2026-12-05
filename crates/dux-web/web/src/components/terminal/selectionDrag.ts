// Touch selection driver over Terminal.select: browsers do not synthesize drag
// mouse events for xterm, and xterm.css sets user-select: none.
import type { IDisposable, IMarker, Terminal } from "@xterm/xterm"

import {
  edgeAutoScroll,
  glyphAt,
  pointToCell,
  rowCells,
  selectionSpan,
  spanHasText,
  wordSpanAt,
  type AnchorWord,
  type ScreenRect,
  type SelectSpan,
} from "@/lib/termselect"

export type SelectionDrag = {
  // Picks the word under the finger and anchors a new selection.
  begin: (touch: Touch) => void
  /// The finger moved: grow the span, and start or stop the edge auto-scroll.
  extend: (touch: Touch) => void
  // Clears the gesture anchor while keeping the painted selection on screen.
  end: () => void
  // True if the last gesture covered only blank cells (false when cut short by the terminal).
  liftFoundOnlyBlanks: () => boolean
  // True if a resize, buffer switch, or scroll-out interrupted the last gesture.
  liftWasCutShort: () => boolean
  // True while a selection gesture is anchored (exposed for tests).
  active: () => boolean
}

export function createSelectionDrag(term: Terminal): SelectionDrag {
  // Interval for edge auto-scroll while a finger is held still (no touchmove fires).
  const SELECT_SCROLL_INTERVAL_MS = 50
  // Anchor rows use xterm IMarkers so they track scrollback trims and line
  // inserts/deletes (normal-screen scroll regions do not move markers).
  let anchorCols: { startCol: number; endColExclusive: number } | null = null
  let anchorStart: IMarker | null = null
  let anchorEnd: IMarker | null = null
  let foundOnlyBlanks = false
  let cutShortVerdict = false
  // Normal-screen viewport hold: marker on the top visible line and prior follow state.
  let holdTop: IMarker | null = null
  let resumeFollowing = false
  let gestureSubscriptions: IDisposable[] = []
  // Last finger position, re-used by autoScrollTick without a fresh touchmove.
  let selectPoint: { clientX: number; clientY: number } | null = null
  let selectScrollTimer: ReturnType<typeof setInterval> | undefined
  // Buffer type at gesture start; a normal/alternate switch invalidates the markers.
  let selectBuffer = ""
  const stopSelectAutoScroll = () => {
    clearInterval(selectScrollTimer)
    selectScrollTimer = undefined
  }
  // Measure .xterm-screen rather than the pane container, which includes the
  // scrollbar gutter and would drift column hit-testing.
  const screenRect = (): ScreenRect | null => {
    const screen = term.element?.querySelector(".xterm-screen")
    if (!screen) return null
    const r = screen.getBoundingClientRect()
    if (!r.width || !r.height) return null
    return { left: r.left, top: r.top, width: r.width, height: r.height }
  }
  const grid = () => ({ cols: term.cols, rows: term.rows })
  const absoluteRow = (viewportRow: number) =>
    term.buffer.active.viewportY + viewportRow
  const lineAt = (row: number) => {
    const line = term.buffer.active.getLine(row)
    if (!line) return undefined
    return { cells: rowCells(line), isWrapped: line.isWrapped }
  }
  // xterm's registerMarker takes a cursor-relative offset; convert from an absolute line.
  const markLine = (row: number): IMarker | undefined => {
    const buffer = term.buffer.active
    return term.registerMarker(row - (buffer.baseY + buffer.cursorY))
  }
  const live = (marker: IMarker | null): marker is IMarker =>
    marker !== null && !marker.isDisposed && marker.line >= 0
  // Hold the viewport in onWriteParsed (before paint): xterm's onScroll fires
  // before viewportY updates, and if the held line is deleted we stay put.
  const keepViewport = () => {
    if (term.buffer.active.type !== "normal" || !live(holdTop)) return
    if (term.buffer.active.viewportY !== holdTop.line) {
      term.scrollToLine(holdTop.line)
    }
  }
  const holdViewport = () => {
    holdTop?.dispose()
    holdTop = markLine(term.buffer.active.viewportY) ?? null
  }
  const release = () => {
    for (const subscription of gestureSubscriptions) subscription.dispose()
    gestureSubscriptions = []
    anchorStart?.dispose()
    anchorEnd?.dispose()
    anchorStart = null
    anchorEnd = null
    if (holdTop) {
      holdTop.dispose()
      holdTop = null
      if (resumeFollowing && term.buffer.active.type === "normal") {
        term.scrollToBottom()
      }
    }
    resumeFollowing = false
  }
  const cellLength = (startRow: number, startCol: number, endRow: number, endCol: number) =>
    (endRow - startRow) * term.cols + endCol - startCol
  const hasText = (span: SelectSpan, anchor: AnchorWord): boolean => {
    const rowAt = (row: number) => lineAt(row)?.cells
    const word = {
      col: anchor.startCol,
      row: anchor.startRow,
      length: cellLength(anchor.startRow, anchor.startCol, anchor.endRow, anchor.endColExclusive),
    }
    return spanHasText(rowAt, word, term.cols) || spanHasText(rowAt, span, term.cols)
  }
  // Finalize lift verdicts at gesture end: a cut-short gesture is never blank,
  // and still-finger highlights are re-checked in case the app erased the text.
  const settle = (cutShort: boolean) => {
    if (!anchorCols) return
    const anchor = currentAnchor()
    if (cutShort || term.buffer.active.type !== selectBuffer || !anchor) {
      foundOnlyBlanks = false
      cutShortVerdict = true
      return
    }
    if (foundOnlyBlanks) return
    const painted = term.getSelectionPosition()
    if (!painted) return
    const span = {
      col: painted.start.x,
      row: painted.start.y,
      length: cellLength(painted.start.y, painted.start.x, painted.end.y, painted.end.x),
    }
    if (!hasText(span, anchor)) select(span.col, span.row, span.length, true)
  }
  const finish = (cutShort: boolean) => {
    settle(cutShort)
    stopSelectAutoScroll()
    release()
    // Drop only the gesture anchor; the painted selection stays visible until the next tap.
    anchorCols = null
    selectPoint = null
    selectBuffer = ""
  }
  const end = () => finish(false)
  const interrupt = () => finish(true)
  const select = (col: number, row: number, length: number, blank: boolean) => {
    foundOnlyBlanks = blank
    // A highlight over blank cells promises a copy that would be empty.
    if (blank) term.clearSelection()
    else term.select(col, row, length)
  }
  const begin = (touch: Touch): void => {
    foundOnlyBlanks = false
    cutShortVerdict = false
    const rect = screenRect()
    if (!rect) return
    term.clearSelection()
    const cell = pointToCell(touch, rect, grid())
    const span = wordSpanAt(lineAt, absoluteRow(cell.row), cell.col)
    const length = cellLength(span.startRow, span.startCol, span.endRow, span.endColExclusive)
    foundOnlyBlanks = true
    if (length <= 0) return
    const start = markLine(span.startRow) ?? null
    const endMarker =
      span.endRow === span.startRow ? start : (markLine(span.endRow) ?? null)
    if (!live(start) || !live(endMarker)) {
      start?.dispose()
      endMarker?.dispose()
      return
    }
    anchorStart = start
    anchorEnd = endMarker === start ? null : endMarker
    anchorCols = { startCol: span.startCol, endColExclusive: span.endColExclusive }
    selectBuffer = term.buffer.active.type
    selectPoint = { clientX: touch.clientX, clientY: touch.clientY }
    gestureSubscriptions.push(term.onResize(interrupt))
    if (selectBuffer === "normal") {
      const buffer = term.buffer.active
      resumeFollowing = buffer.viewportY >= buffer.baseY
      holdViewport()
      gestureSubscriptions.push(term.onWriteParsed(keepViewport))
    }
    const pressed = { col: span.startCol, row: span.startRow, length }
    select(pressed.col, pressed.row, length, !hasText(pressed, span))
    // Safari lacks vibrate() and other browsers may throw without user activation.
    try {
      navigator.vibrate?.(10)
    } catch {
      // A missing buzz is not worth failing a selection over.
    }
  }
  const currentAnchor = (): AnchorWord | null => {
    const cols = anchorCols
    const endMarker = anchorEnd ?? anchorStart
    if (!cols || !live(anchorStart) || !live(endMarker)) return null
    return {
      startRow: anchorStart.line,
      startCol: cols.startCol,
      endRow: endMarker.line,
      endColExclusive: cols.endColExclusive,
    }
  }
  const apply = (): void => {
    const point = selectPoint
    if (!anchorCols || !point) return
    const anchor = currentAnchor()
    if (term.buffer.active.type !== selectBuffer || !anchor) {
      interrupt()
      return
    }
    const rect = screenRect()
    if (!rect) return
    const cell = pointToCell(point, rect, grid())
    const row = absoluteRow(cell.row)
    const cells = rowCells(term.buffer.active.getLine(row))
    // Snap continuation cells to their owning wide glyph so backwards drags do not split it.
    const focus = glyphAt(cells, cell.col)
    const span = selectionSpan(anchor, { col: focus.col, row }, term.cols, focus.width)
    // Re-check text on every move because markers track lines, not rewritten cell contents.
    select(span.col, span.row, span.length, !hasText(span, anchor))
  }
  const autoScrollTick = (): void => {
    const point = selectPoint
    const rect = screenRect()
    if (!point || !rect || !anchorCols) {
      stopSelectAutoScroll()
      return
    }
    const direction = edgeAutoScroll(point.clientY, rect)
    if (direction === 0) {
      stopSelectAutoScroll()
      return
    }
    // Step one row per tick for a controllable walk, updating the viewport hold to match.
    term.scrollLines(direction)
    if (holdTop) holdViewport()
    apply()
  }
  const extend = (touch: Touch): void => {
    selectPoint = { clientX: touch.clientX, clientY: touch.clientY }
    const rect = screenRect()
    const past = rect ? edgeAutoScroll(touch.clientY, rect) !== 0 : false
    if (past && anchorCols) {
      if (selectScrollTimer === undefined) {
        selectScrollTimer = setInterval(autoScrollTick, SELECT_SCROLL_INTERVAL_MS)
      }
    } else {
      stopSelectAutoScroll()
    }
    apply()
  }
  return {
    begin,
    extend,
    end,
    liftFoundOnlyBlanks: () => foundOnlyBlanks,
    liftWasCutShort: () => cutShortVerdict,
    active: () => anchorCols !== null,
  }
}
