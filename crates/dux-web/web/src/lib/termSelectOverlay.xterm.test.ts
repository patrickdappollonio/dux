// @vitest-environment jsdom
import { Unicode11Addon } from "@xterm/addon-unicode11"
import { Terminal } from "@xterm/xterm"
import { afterEach, describe, expect, it } from "vitest"

import {
  cellRange,
  copyText,
  itemColumn,
  screenModel,
  selectSpanOf,
  type ModelPoint,
  type OverlayRow,
} from "./termSelectOverlay"
import { rowCells } from "./termselect"

// These mount the real `@xterm/xterm`, as `termselect.xterm.test.ts` does, so
// the widths, the wrap flags and the copied text are xterm's own answers. No
// private field is touched: nothing here needs layout.

// xterm calls the legacy `addListener` on `matchMedia`, which jsdom lacks.
function stubMatchMedia(): () => void {
  const previous = Object.getOwnPropertyDescriptor(window, "matchMedia")
  Object.defineProperty(window, "matchMedia", {
    configurable: true,
    writable: true,
    value: (query: string) =>
      ({
        matches: false,
        media: query,
        onchange: null,
        addListener() {},
        removeListener() {},
        addEventListener() {},
        removeEventListener() {},
        dispatchEvent: () => false,
      }) as unknown as MediaQueryList,
  })
  return () => {
    if (previous) Object.defineProperty(window, "matchMedia", previous)
    else delete (window as { matchMedia?: unknown }).matchMedia
  }
}

let restoreMedia: (() => void) | null = null
const opened: Terminal[] = []

afterEach(() => {
  for (const term of opened.splice(0)) term.dispose()
  restoreMedia?.()
  restoreMedia = null
  document.body.innerHTML = ""
})

async function openTerminal(text: string, cols = 20, rows = 5): Promise<Terminal> {
  restoreMedia = stubMatchMedia()
  const host = document.createElement("div")
  document.body.appendChild(host)
  const term = new Terminal({ cols, rows, allowProposedApi: true })
  // The width table every dux pane runs with.
  term.loadAddon(new Unicode11Addon())
  term.unicode.activeVersion = "11"
  term.open(host)
  opened.push(term)
  await new Promise<void>((resolve) => term.write(text, resolve))
  return term
}

const model = (term: Terminal): OverlayRow[] =>
  screenModel(term.buffer.active, term.rows)

const lineAt = (term: Terminal) => (row: number) => {
  const line = term.buffer.active.getLine(row)
  return line ? { cells: rowCells(line), isWrapped: line.isWrapped } : undefined
}

/** The text the overlay copies and the text xterm's own selection copies, for
 * the same two model points. */
function bothCopies(term: Terminal, a: ModelPoint, b: ModelPoint) {
  const rows = model(term)
  const range = cellRange(
    { row: a.row, col: itemColumn(rows[a.row], a.item, a.offset) },
    { row: b.row, col: itemColumn(rows[b.row], b.item, b.offset) },
    term.buffer.active.viewportY,
  )
  const span = selectSpanOf(range, term.cols)
  term.select(span.col, span.row, span.length)
  return { overlay: copyText(lineAt(term), range), xterm: term.getSelection() }
}

describe("screenModel", () => {
  it("keeps ASCII as runs and every other glyph as one item of its own width", async () => {
    const term = await openTerminal("ab 中x e\u0301!")
    expect(model(term)[0].items).toEqual([
      { kind: "run", col: 0, cells: 3, text: "ab " },
      { kind: "glyph", col: 3, cells: 2, text: "中" },
      { kind: "run", col: 5, cells: 2, text: "x " },
      { kind: "glyph", col: 7, cells: 1, text: "e\u0301" },
      { kind: "run", col: 8, cells: 1, text: "!" },
    ])
  })

  it("makes a one-cell non-ASCII character an item of its own, never part of a run", async () => {
    // Each is one cell wide and one UTF-16 unit long, so only the ASCII range
    // keeps it out of a run.
    const term = await openTerminal("a\u2500b \u00e9\u00a0c")
    expect(model(term)[0].items).toEqual([
      { kind: "run", col: 0, cells: 1, text: "a" },
      { kind: "glyph", col: 1, cells: 1, text: "\u2500" },
      { kind: "run", col: 2, cells: 2, text: "b " },
      { kind: "glyph", col: 4, cells: 1, text: "\u00e9" },
      { kind: "glyph", col: 5, cells: 1, text: "\u00a0" },
      { kind: "run", col: 6, cells: 1, text: "c" },
    ])
  })

  it("leaves out trailing blanks except on a row the next row continues", async () => {
    const term = await openTerminal("hi   \r\nabcde     fgh", 10)
    const rows = model(term)
    expect(rows[0]).toEqual({ items: [{ kind: "run", col: 0, cells: 2, text: "hi" }], continues: false })
    expect(rows[1]).toEqual({
      items: [{ kind: "run", col: 0, cells: 10, text: "abcde     " }],
      continues: true,
    })
    expect(rows[2]).toEqual({ items: [{ kind: "run", col: 0, cells: 3, text: "fgh" }], continues: false })
  })

  it("keeps a wrapped row's trailing blank where a wide glyph did not fit", async () => {
    const term = await openTerminal("abcdefghi中", 10)
    const rows = model(term)
    expect(rows[0].items).toEqual([{ kind: "run", col: 0, cells: 10, text: "abcdefghi " }])
    expect(rows[1].items).toEqual([{ kind: "glyph", col: 0, cells: 2, text: "中" }])
  })
})

describe("copyText", () => {
  it("joins a wrapped line as the terminal's own selection does", async () => {
    const term = await openTerminal("abcde     fghij", 10)
    const copies = bothCopies(term, { row: 0, item: 0, offset: 2 }, { row: 1, item: 0, offset: 3 })
    expect(copies.overlay).toBe("cde     fgh")
    expect(copies.overlay).toBe(copies.xterm)
  })

  it("copies a wide glyph whole from its item", async () => {
    const term = await openTerminal("ab 中文 cd")
    const copies = bothCopies(term, { row: 0, item: 1, offset: 0 }, { row: 0, item: 3, offset: 2 })
    expect(copies.overlay).toBe("中文 c")
    expect(copies.overlay).toBe(copies.xterm)
  })

  it("copies a combining mark with its base", async () => {
    const term = await openTerminal("cafe\u0301 au lait")
    const copies = bothCopies(term, { row: 0, item: 0, offset: 0 }, { row: 0, item: 1, offset: 1 })
    expect(copies.overlay).toBe("cafe\u0301")
    expect(copies.overlay).toBe(copies.xterm)
  })

  it("copies a no-break space as a space, as the terminal's own selection does", async () => {
    const term = await openTerminal("a\u00a0b")
    const copies = bothCopies(term, { row: 0, item: 0, offset: 0 }, { row: 0, item: 2, offset: 1 })
    expect(copies.overlay).toBe("a b")
    expect(copies.overlay).toBe(copies.xterm)
  })

  it("ends each unwrapped row at its last character", async () => {
    const term = await openTerminal("hi\r\nyo\r\n")
    const copies = bothCopies(term, { row: 0, item: 0, offset: 0 }, { row: 1, item: 1, offset: 0 })
    expect(copies.overlay).toBe("hi\nyo")
    expect(copies.overlay).toBe(copies.xterm)
  })
})
