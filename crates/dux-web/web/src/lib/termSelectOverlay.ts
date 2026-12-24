/** The model of the touch "select text" overlay: invisible real text laid over
 * the terminal's visible screen so the phone's own selection works on it. */

import type {
  BufferLineLike,
  Cell,
  GridSize,
  RowCell,
  SelectSpan,
  WrappedRow,
} from "./termselect"
import { rowCells } from "./termselect"

/** A run is printable ASCII laid out as inline text, one cell per character; a
 * glyph is anything else, one fixed box of `cells` (1, or 2 when wide). */
export interface OverlayItem {
  kind: "run" | "glyph"
  col: number
  cells: number
  text: string
}

export interface OverlayRow {
  items: OverlayItem[]
  /** The next row is a wrapped continuation of this one. */
  continues: boolean
}

/** The slice of xterm's public `IBuffer` the screen model reads. */
export interface ScreenBuffer {
  viewportY: number
  getLine(y: number): (BufferLineLike & { readonly isWrapped: boolean }) | undefined
}

function isBlank(cell: RowCell): boolean {
  return cell.chars === "" || cell.chars === " "
}

function isPrintableAscii(cell: RowCell): boolean {
  if (cell.width !== 1) return false
  if (cell.chars === "") return true
  if (cell.chars.length !== 1) return false
  const code = cell.chars.charCodeAt(0)
  return code >= 0x20 && code <= 0x7e
}

/** Builds one row's items; trailing blanks are left out unless the row continues. */
export function overlayRow(cells: readonly RowCell[], continues: boolean): OverlayRow {
  let end = cells.length
  if (!continues) {
    while (end > 0 && (isBlank(cells[end - 1]) || cells[end - 1].width === 0)) end--
  }
  const items: OverlayItem[] = []
  let run: OverlayItem | null = null
  for (let col = 0; col < end; col++) {
    const cell = cells[col]
    if (cell.width === 0) continue
    if (isPrintableAscii(cell)) {
      if (!run) {
        run = { kind: "run", col, cells: 0, text: "" }
        items.push(run)
      }
      run.cells += 1
      run.text += cell.chars === "" ? " " : cell.chars
      continue
    }
    run = null
    items.push({ kind: "glyph", col, cells: cell.width, text: cell.chars })
  }
  return { items, continues }
}

/** The model of the rows the viewport shows, read through xterm's public buffer API. */
export function screenModel(buffer: ScreenBuffer, rows: number): OverlayRow[] {
  const model: OverlayRow[] = []
  for (let y = buffer.viewportY; y < buffer.viewportY + rows; y++) {
    const continues = buffer.getLine(y + 1)?.isWrapped ?? false
    model.push(overlayRow(rowCells(buffer.getLine(y)), continues))
  }
  return model
}

/** The same row with every run split into one-cell glyphs, for a row whose
 * runs the browser did not lay out to their cells. */
export function singleItems(row: OverlayRow): OverlayRow {
  const items = row.items.flatMap((item): OverlayItem[] =>
    item.kind === "glyph"
      ? [item]
      : [...item.text].map((text, i) => ({ kind: "glyph", col: item.col + i, cells: 1, text })),
  )
  return { items, continues: row.continues }
}

export interface Pitch {
  cellWidth: number
  cellHeight: number
}

/** The cell pitch from `.xterm-screen`'s size, the grid xterm's renderers fill. */
export function cellPitch(screen: { width: number; height: number }, grid: GridSize): Pitch {
  return { cellWidth: screen.width / grid.cols, cellHeight: screen.height / grid.rows }
}

/** A position and length along one axis, in CSS pixels. */
export interface AxisSpan {
  start: number
  size: number
}

const snap = (px: number) => Math.round(px * 64) / 64

/** Where `count` cells from `index` lie along one axis. Both edges are rounded
 * to 1/64 px and the size is their difference, so items laid end to end never
 * drift from the grid. */
export function gridSpan(index: number, count: number, pitch: number): AxisSpan {
  const start = snap(index * pitch)
  return { start, size: snap((index + count) * pitch) - start }
}

/** The letter-spacing that makes an item exactly `cells` wide, from its width
 * measured with no letter-spacing. Browsers add the spacing after every
 * character: once per cell in a run, and once for a glyph, which is one
 * character however many cells it covers. A selection is painted over the
 * spaced width, so a glyph wider or narrower than its cells would paint past
 * them or short of them. */
export function itemLetterSpacing(
  item: OverlayItem,
  measuredWidth: number,
  cellWidth: number,
): number {
  const spaced = item.kind === "run" ? item.cells : 1
  return (item.cells * cellWidth - measuredWidth) / spaced
}

/** Where each item of a row sits when the items are laid out one after the
 * other in a line: the gap before it (non-zero only where the row skips a
 * column) and its width, both from the snapped grid so the items never drift. */
export function rowSpans(
  row: OverlayRow,
  cellWidth: number,
): { gap: number; width: number }[] {
  let end = 0
  return row.items.map((item) => {
    const span = gridSpan(item.col, item.cells, cellWidth)
    const gap = span.start - end
    end = span.start + span.size
    return { gap, width: span.size }
  })
}

/** Whether a laid-out run misses its cells by more than a quarter of a device pixel. */
export function runMissesCells(
  measuredWidth: number,
  cells: number,
  cellWidth: number,
  devicePixelRatio: number,
): boolean {
  return Math.abs(measuredWidth - cells * cellWidth) > 0.25 / devicePixelRatio
}

/** A selection end in the model: the item it falls in (`items.length` for past
 * the row's last item) and the UTF-16 offset in that item's text. */
export interface ModelPoint {
  row: number
  item: number
  offset: number
}

/** The cell boundary a model point stands at. An offset anywhere inside a
 * glyph stands after the whole glyph. */
export function itemColumn(row: OverlayRow, item: number, offset: number): number {
  const target = row.items[item]
  if (!target) {
    const last = row.items[row.items.length - 1]
    return last ? last.col + last.cells : 0
  }
  if (target.kind === "glyph") return offset > 0 ? target.col + target.cells : target.col
  return target.col + Math.min(Math.max(offset, 0), target.cells)
}

/** A forward selection over buffer rows, the end column exclusive. */
export interface CellRange {
  startRow: number
  startCol: number
  endRow: number
  endCol: number
}

/** Orders two viewport cell boundaries and moves them to buffer rows. */
export function cellRange(a: Cell, b: Cell, viewportY: number): CellRange {
  const [start, end] = a.row < b.row || (a.row === b.row && a.col <= b.col) ? [a, b] : [b, a]
  return {
    startRow: start.row + viewportY,
    startCol: start.col,
    endRow: end.row + viewportY,
    endCol: end.col,
  }
}

/** The `Terminal.select(column, row, length)` triple for a range. */
export function selectSpanOf(range: CellRange, cols: number): SelectSpan {
  return {
    col: range.startCol,
    row: range.startRow,
    length: (range.endRow - range.startRow) * cols + range.endCol - range.startCol,
  }
}

/** One row's text from `start` to `end`, as xterm's `translateToString` with
 * `trimRight`: it stops after the last cell holding a character. */
function rowText(cells: readonly RowCell[], start: number, end: number): string {
  let trimmed = 0
  for (let x = cells.length - 1; x >= 0; x--) {
    if (cells[x].chars !== "") {
      trimmed = x + Math.max(cells[x].width, 1)
      break
    }
  }
  let text = ""
  for (let x = start; x < Math.min(end, trimmed); x += Math.max(cells[x].width, 1)) {
    text += cells[x].chars === "" ? " " : cells[x].chars
  }
  return text
}

/** The text a mouse selection of `range` copies in xterm: each row trimmed of
 * its empty cells, wrapped rows joined, others on lines of their own, and
 * non-breaking spaces turned into spaces. */
export function copyText(lineAt: (row: number) => WrappedRow | undefined, range: CellRange): string {
  const lines: string[] = []
  for (let row = range.startRow; row <= range.endRow; row++) {
    const line = lineAt(row)
    const cells = line?.cells ?? []
    const start = row === range.startRow ? range.startCol : 0
    const end = row === range.endRow ? range.endCol : cells.length
    const text = rowText(cells, start, end)
    if (row > range.startRow && line?.isWrapped) lines[lines.length - 1] += text
    else lines.push(text)
  }
  return lines.map((line) => line.replace(/\u00a0/g, " ")).join("\n")
}
