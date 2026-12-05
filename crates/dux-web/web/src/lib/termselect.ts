/** Touch selection drives `Terminal.select(col, row, length)` directly because
 * xterm's mouse selection ignores touch drags and `.xterm` sets `user-select: none`. */

/** A zero-based grid cell. `row` is whatever space the caller is working in. */
export interface Cell {
  col: number
  row: number
}

/** The bounding rect of xterm's `.xterm-screen`, in client coordinates. */
export interface ScreenRect {
  left: number
  top: number
  width: number
  height: number
}

export interface GridSize {
  cols: number
  rows: number
}

/** Maps a client point to a clamped grid cell; pass `.xterm-screen`'s rect
 * (the pane container includes the scrollbar gutter and skews column width). */
export function pointToCell(
  point: { clientX: number; clientY: number },
  rect: ScreenRect,
  grid: GridSize,
): Cell {
  const cellWidth = rect.width / grid.cols
  const cellHeight = rect.height / grid.rows
  const col = Math.floor((point.clientX - rect.left) / cellWidth)
  const row = Math.floor((point.clientY - rect.top) / cellHeight)
  return {
    col: clamp(col, 0, grid.cols - 1),
    row: clamp(row, 0, grid.rows - 1),
  }
}

function clamp(value: number, low: number, high: number): number {
  if (!Number.isFinite(value)) return low
  return Math.min(Math.max(value, low), Math.max(low, high))
}

/** One cell from xterm's `IBufferCell`: `width` is 2 for a wide glyph, 0 for
 * its continuation cell, 1 otherwise (`chars` is `""` when empty or width 0). */
export interface RowCell {
  chars: string
  width: number
}

/** The slice of xterm's public `IBufferLine` this module reads. */
export interface BufferLineLike {
  length: number
  getCell(x: number): { getChars(): string; getWidth(): number } | undefined
}

/** Extracts a buffer row into dense `RowCell` data, filling missing cells as blanks. */
export function rowCells(line: BufferLineLike | undefined): RowCell[] {
  if (!line) return []
  const cells: RowCell[] = []
  for (let x = 0; x < line.length; x++) {
    const cell = line.getCell(x)
    cells.push({
      chars: cell?.getChars() ?? "",
      width: cell?.getWidth() ?? 1,
    })
  }
  return cells
}

/** Matches xterm's default `wordSeparator` so touch long-press and mouse double-click pick the same word. */
export const DEFAULT_WORD_SEPARATORS = " ()[]{}',\"`"

/** A half-open column range on one buffer row. */
export interface WordRange {
  startCol: number
  endColExclusive: number
}

/** A resolved glyph's starting column and cell width. */
export interface Glyph {
  col: number
  width: number
}

/**
 * The glyph occupying a column.
 *
 * A wide glyph lives in a width-2 cell followed by a width-0 CONTINUATION cell,
 * and a finger on that second cell is on the glyph. Every column reaching the
 * selection arithmetic goes through here in BOTH directions: a forward drag
 * needs the glyph's far edge and a backwards drag its near one, and a backwards
 * drag that skips this step starts the span mid-glyph, dropping the glyph and
 * leaving a stray blank at the front of the copied text.
 *
 * A column past the end of the row answers as itself, one cell wide: the caller
 * is choosing an edge rather than a character.
 */
export function glyphAt(cells: readonly RowCell[], col: number): Glyph {
  if (col < 0 || col >= cells.length) return { col, width: 1 }
  let start = col
  while (start > 0 && cells[start].width === 0) start--
  return { col: start, width: Math.max(cells[start].width, 1) }
}

/** Returns the word column range on one row, matching xterm's `_getWordAt`
 * (blank runs expand; other separators select only themselves). For wraps use `wordSpanAt`. */
export function wordRangeAt(
  cells: readonly RowCell[],
  col: number,
  separators: string = DEFAULT_WORD_SEPARATORS,
): WordRange {
  // Return an empty range instead of clamping so out-of-row presses select nothing.
  if (col < 0 || col >= cells.length) {
    return { startCol: col, endColExclusive: col }
  }
  let start = glyphAt(cells, col).col

  if (isBlank(cells[start])) {
    let end = start + 1
    while (start > 0 && isBlank(cells[start - 1])) start--
    while (end < cells.length && isBlank(cells[end])) end++
    return { startCol: start, endColExclusive: end }
  }
  let end = start + Math.max(cells[start].width, 1)
  if (isSeparator(cells[start], separators)) {
    return { startCol: start, endColExclusive: end }
  }
  while (start > 0) {
    const prev = glyphAt(cells, start - 1).col
    if (isSeparator(cells[prev], separators)) break
    start = prev
  }
  while (end < cells.length) {
    if (isSeparator(cells[end], separators)) break
    end += Math.max(cells[end].width, 1)
  }
  return { startCol: start, endColExclusive: Math.min(end, cells.length) }
}

function isBlank(cell: RowCell): boolean {
  return cell.chars === "" || cell.chars === " "
}

function isSeparator(cell: RowCell, separators: string): boolean {
  // Width-0 continuation cells have empty chars but belong to the preceding wide glyph.
  if (cell.width === 0) return false
  return isBlank(cell) || separators.includes(cell.chars)
}

/** One physical buffer row and whether it wraps from the row above. */
export interface WrappedRow {
  cells: readonly RowCell[]
  /** xterm's public `IBufferLine.isWrapped`. */
  isWrapped: boolean
}

/** Returns the word at `(row, col)`, expanding across `isWrapped` row breaks
 * when both seam cells are non-separators; blank runs do not cross wraps. */
export function wordSpanAt(
  lineAt: (row: number) => WrappedRow | undefined,
  row: number,
  col: number,
  separators: string = DEFAULT_WORD_SEPARATORS,
): AnchorWord {
  const line = lineAt(row)
  if (!line) {
    return { startRow: row, startCol: col, endRow: row, endColExclusive: col }
  }
  const range = wordRangeAt(line.cells, col, separators)
  const span: AnchorWord = {
    startRow: row,
    startCol: range.startCol,
    endRow: row,
    endColExclusive: range.endColExclusive,
  }
  const empty = range.endColExclusive <= range.startCol
  if (empty || isBlank(line.cells[range.startCol])) return span

  const start = wordStartAcrossWraps(lineAt, span.startRow, span.startCol, separators)
  const end = wordEndAcrossWraps(lineAt, span.endRow, span.endColExclusive, separators)
  return {
    startRow: start.row,
    startCol: start.col,
    endRow: end.row,
    endColExclusive: end.colExclusive,
  }
}

/** Extends a word's start backwards across `isWrapped` rows above it. */
export function wordStartAcrossWraps(
  lineAt: (row: number) => WrappedRow | undefined,
  startRow: number,
  startCol: number,
  separators: string = DEFAULT_WORD_SEPARATORS,
): { row: number; col: number } {
  let row = startRow
  let col = startCol
  while (col === 0) {
    if (!lineAt(row)?.isWrapped) break
    const above = lineAt(row - 1)
    if (!above || above.cells.length === 0) break
    const last = above.cells.length - 1
    if (isSeparator(above.cells[last], separators)) break
    row -= 1
    col = wordRangeAt(above.cells, last, separators).startCol
  }
  return { row, col }
}

/** Extends a word's end forwards across `isWrapped` rows below it. */
export function wordEndAcrossWraps(
  lineAt: (row: number) => WrappedRow | undefined,
  endRow: number,
  endColExclusive: number,
  separators: string = DEFAULT_WORD_SEPARATORS,
): { row: number; colExclusive: number } {
  let row = endRow
  let colExclusive = endColExclusive
  for (;;) {
    const here = lineAt(row)
    if (!here || colExclusive < here.cells.length) break
    const below = lineAt(row + 1)
    if (!below?.isWrapped || below.cells.length === 0) break
    if (isSeparator(below.cells[0], separators)) break
    row += 1
    colExclusive = wordRangeAt(below.cells, 0, separators).endColExclusive
  }
  return { row, colExclusive }
}

/** The forward triple `Terminal.select(column, row, length)` wants. */
export interface SelectSpan {
  col: number
  row: number
  length: number
}

/** Reports whether a forward span covers any non-blank cell, stopping at the
 * first hit to avoid building the selected string on every touchmove. */
export function spanHasText(
  rowAt: (row: number) => readonly RowCell[] | undefined,
  span: SelectSpan,
  cols: number,
): boolean {
  let row = span.row
  let col = span.col
  let remaining = span.length
  while (remaining > 0) {
    const cells = rowAt(row)
    const end = Math.min(cols, col + remaining)
    if (cells) {
      for (let x = col; x < end && x < cells.length; x++) {
        if (!isBlank(cells[x])) return true
      }
    }
    remaining -= end - col
    row += 1
    col = 0
  }
  return false
}

/** A word anchored to absolute buffer rows (start and end rows differ when wrapped). */
export interface AnchorWord {
  startRow: number
  startCol: number
  endRow: number
  endColExclusive: number
}

/**
 * The span running from the long-pressed WORD out to the finger.
 *
 * The anchor is a word rather than a point because that is the gesture every
 * touch platform ships: a forward drag keeps the word's start and takes the
 * focus cell, a backwards drag keeps the word's end and starts at the focus
 * cell, and a finger still inside the word leaves the whole word selected.
 *
 * Every row here is an ABSOLUTE buffer line
 * (`buffer.active.viewportY + viewportRow`), which is what `select()` takes.
 *
 * `focus` and `focusCellWidth` must come from `glyphAt`, never straight from
 * `pointToCell`: on the right half of a wide glyph the raw column is the
 * CONTINUATION cell, and a backwards drag would start the span inside the glyph.
 * The width applies only on a FORWARD drag, where the focus cell ends the span;
 * on a backwards drag it is the START and its columns are already inside.
 */
export function selectionSpan(
  anchor: AnchorWord,
  focus: Cell,
  cols: number,
  focusCellWidth: number = 1,
): SelectSpan {
  const index = (col: number, row: number) => row * cols + col
  const anchorStart = index(anchor.startCol, anchor.startRow)
  const anchorEnd = index(anchor.endColExclusive, anchor.endRow)
  const focusStart = index(focus.col, focus.row)
  const focusEnd = focusStart + Math.max(focusCellWidth, 1)

  if (focusEnd > anchorEnd) {
    return {
      col: anchor.startCol,
      row: anchor.startRow,
      length: focusEnd - anchorStart,
    }
  }
  if (focusStart < anchorStart) {
    return { col: focus.col, row: focus.row, length: anchorEnd - focusStart }
  }
  return {
    col: anchor.startCol,
    row: anchor.startRow,
    length: anchorEnd - anchorStart,
  }
}

/** Returns a single-row scroll direction (`-1 | 0 | 1`) for out-of-viewport drags;
 * capped to one row per touchmove (60-120Hz) like `dragWheelReport`. */
export function edgeAutoScroll(clientY: number, rect: ScreenRect): -1 | 0 | 1 {
  if (clientY < rect.top) return -1
  if (clientY > rect.top + rect.height) return 1
  return 0
}
