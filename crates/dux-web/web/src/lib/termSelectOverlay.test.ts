import { describe, expect, it } from "vitest"

import {
  cellRange,
  gridSpan,
  itemColumn,
  overlayRow,
  runLetterSpacing,
  runMissesCells,
  screenModel,
  singleItems,
} from "./termSelectOverlay"
import type { RowCell } from "./termselect"

const ascii = (text: string): RowCell[] =>
  [...text].map((chars) => ({ chars, width: 1 }))

describe("gridSpan", () => {
  it("lays a long row of mixed items end to end with no accumulated error", () => {
    // A 351px screen over 41 columns, the pitch of a real phone, stretched to a
    // thousand columns so any per-item rounding would add up to whole pixels.
    const pitch = 351 / 41
    const sizes = [1, 2, 5, 1, 1, 2, 7]
    let col = 0
    let laidOut = 0
    for (let i = 0; col < 1000; i++) {
      const cells = sizes[i % sizes.length]
      const span = gridSpan(col, cells, pitch)
      expect(span.start).toBe(laidOut)
      expect(span.start * 64).toBe(Math.round(span.start * 64))
      expect(Math.abs(span.start - col * pitch)).toBeLessThanOrEqual(1 / 128)
      laidOut += span.size
      col += cells
    }
    expect(Math.abs(laidOut - col * pitch)).toBeLessThanOrEqual(1 / 128)
  })
})

describe("runLetterSpacing", () => {
  it("spreads a run measured narrower than its cells to exactly its cells", () => {
    // The browser adds letter-spacing after every character, the last included.
    const spacing = runLetterSpacing(7 * 7.8, 7, 8.5)
    expect(7 * 7.8 + 7 * spacing).toBeCloseTo(7 * 8.5, 10)
  })
})

describe("runMissesCells", () => {
  it("tolerates a quarter of a device pixel and no more", () => {
    // At 2x a device pixel is half a CSS pixel, so the tolerance is 0.125px.
    expect(runMissesCells(10 * 8 + 0.12, 10, 8, 2)).toBe(false)
    expect(runMissesCells(10 * 8 - 0.13, 10, 8, 2)).toBe(true)
    expect(runMissesCells(10 * 8 + 0.13, 10, 8, 1)).toBe(false)
  })
})

describe("singleItems", () => {
  it("splits each run into one-cell items at their own columns", () => {
    const row = overlayRow([...ascii("ab"), { chars: "中", width: 2 }, { chars: "", width: 0 }, ...ascii("c")], false)
    expect(singleItems(row).items).toEqual([
      { kind: "glyph", col: 0, cells: 1, text: "a" },
      { kind: "glyph", col: 1, cells: 1, text: "b" },
      { kind: "glyph", col: 2, cells: 2, text: "中" },
      { kind: "glyph", col: 4, cells: 1, text: "c" },
    ])
  })
})

describe("itemColumn", () => {
  const row = overlayRow(
    [...ascii("ab"), { chars: "😀", width: 2 }, { chars: "", width: 0 }, ...ascii("cd")],
    false,
  )

  it("counts one cell per character inside a run", () => {
    expect(itemColumn(row, 0, 1)).toBe(1)
    expect(itemColumn(row, 2, 2)).toBe(6)
  })

  it("puts any offset inside a glyph after the whole glyph", () => {
    // The emoji is two UTF-16 units; offset 1 sits between its surrogates.
    expect(itemColumn(row, 1, 0)).toBe(2)
    expect(itemColumn(row, 1, 1)).toBe(4)
    expect(itemColumn(row, 1, 2)).toBe(4)
  })

  it("answers the end of the row for a point past its last item", () => {
    expect(itemColumn(row, 3, 0)).toBe(6)
    expect(itemColumn(overlayRow(ascii("   "), false), 0, 0)).toBe(0)
  })
})

describe("cellRange", () => {
  it("orders a backwards selection and moves it to buffer rows", () => {
    expect(cellRange({ row: 3, col: 2 }, { row: 1, col: 5 }, 40)).toEqual({
      startRow: 41,
      startCol: 5,
      endRow: 43,
      endCol: 2,
    })
    expect(cellRange({ row: 1, col: 7 }, { row: 1, col: 4 }, 0)).toEqual({
      startRow: 1,
      startCol: 4,
      endRow: 1,
      endCol: 7,
    })
  })
})

describe("screenModel", () => {
  it("reads the rows the viewport shows and the wrap flag of the row below them", () => {
    // Ten buffer lines, the viewport showing lines 5 to 7, and line 8 wrapping from 7.
    const line = (y: number) => {
      const cells = ascii(`line ${y}`)
      return {
        length: cells.length,
        isWrapped: y === 8,
        getCell: (x: number) => ({ getChars: () => cells[x].chars, getWidth: () => cells[x].width }),
      }
    }
    const buffer = { viewportY: 5, getLine: (y: number) => (y < 10 ? line(y) : undefined) }
    const rows = screenModel(buffer, 3)
    expect(rows.map((row) => row.items[0].text)).toEqual(["line 5", "line 6", "line 7"])
    expect(rows.map((row) => row.continues)).toEqual([false, false, true])
  })
})
