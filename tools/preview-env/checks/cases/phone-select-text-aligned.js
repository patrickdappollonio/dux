// The select-text mode lays invisible real text over the terminal's drawn
// screen, so it must sit on the drawn cells to within a device pixel, at every
// pixel density a phone has. The terminal is WebGL, so what it draws is read
// from a picture taken at device resolution.
const S = require("../selectText.js")

const SCALES = [2, 3, 2.625]
const LIMIT = 1 // device pixels
const READY = "/tmp/select-check-ready"
const TTY = "/tmp/select-check-tty"
const LONG = "0123456789".repeat(10)
const BLOCK = String.raw`\342\226\210`
const CHECK = String.raw`\342\234\223`
const MARKED = "✓ check mark"
const WIDE = String.raw`\344\270\255`
// A wide character, two cells, before a blank and a word.
const WIDE_ROW = "中 wide"
// The blocks' row as its text starts, and the column after its last character.
const BLOCK_ROW = "█ █"
const ROW_ENDS = { [BLOCK_ROW]: 9 }
// The program writes which terminal it runs on, so the check can ask that
// terminal's size when it measures: the message box holds this long line until
// it is sent, and the terminal gets its full height back only after that.
// Content starts on the fifth row, below the pane's flap. The blocks are at
// columns 0, 2, and 4 to 6 (three beside each other), 8, with spaces between;
// the row after them starts with a check mark, a glyph, before a run of letters,
// and the next one with a wide character.
const PROGRAM = String.raw`sleep 1; tty > ${TTY}; printf '\033[2J\033[5;1H'; printf 'plain text line\n${LONG}\n${BLOCK} ${BLOCK} ${BLOCK}${BLOCK}${BLOCK} ${BLOCK}\n${CHECK} check mark\n${WIDE} wide\nend\n'; touch ${READY}`
// How much brighter than one highlight a pixel over plain background may read
// (of 255) before it counts as two highlights over each other.
const BRIGHTER = 4

// Every item's left edge and every row's top, against the cell grid of the
// terminal's screen as the shell's own terminal size gives it.
function gridErrors(page, grid) {
  return page.evaluate(
    ({ cols, rows, overlay, terminal }) => {
      const screen = [...document.querySelectorAll(`${terminal} .xterm-screen`)].find((s) => s.getBoundingClientRect().width > 0).getBoundingClientRect()
      const dpr = window.devicePixelRatio
      let worstX = { err: 0, at: "no item" }
      let worstY = { err: 0, at: "no row" }
      let items = 0
      for (const row of document.querySelector(overlay).querySelectorAll("[data-row]")) {
        const r = Number(row.dataset.row)
        const topErr = Math.abs(row.getBoundingClientRect().top - (screen.top + (r * screen.height) / rows)) * dpr
        if (topErr >= worstY.err) worstY = { err: topErr, at: `row ${r}` }
        for (const item of row.children) {
          const c = Number(item.dataset.col)
          items++
          const err = Math.abs(item.getBoundingClientRect().left - (screen.left + (c * screen.width) / cols)) * dpr
          if (err >= worstX.err) worstX = { err, at: `row ${r} column ${c}` }
        }
      }
      return { items, worstX, worstY }
    },
    { ...grid, overlay: S.OVERLAY, terminal: S.TERMINAL },
  )
}

// A caret asked for at the middle of every cell an item covers lands in that item.
function carets(page, grid) {
  return page.evaluate(
    ({ cols, rows, overlay, terminal }) => {
      const screen = [...document.querySelectorAll(`${terminal} .xterm-screen`)].find((s) => s.getBoundingClientRect().width > 0).getBoundingClientRect()
      let sampled = 0
      const misses = []
      for (const row of document.querySelector(overlay).querySelectorAll("[data-row]")) {
        const r = Number(row.dataset.row)
        for (const item of row.children) {
          const col = Number(item.dataset.col)
          for (let c = col; c < col + Number(item.dataset.cells); c++) {
            sampled++
            const x = screen.left + ((c + 0.5) * screen.width) / cols
            const y = screen.top + ((r + 0.5) * screen.height) / rows
            const range = document.caretRangeFromPoint(x, y)
            const node = range && range.startContainer
            const owner = node && (node.nodeType === 3 ? node.parentElement : node)
            if (owner !== item) misses.push(`row ${r} column ${c} landed in ${owner ? `${owner.tagName.toLowerCase()}${owner.dataset && owner.dataset.col !== undefined ? ` at column ${owner.dataset.col}` : ""}` : "nothing"}`)
          }
        }
      }
      return { sampled, misses }
    },
    { ...grid, overlay: S.OVERLAY, terminal: S.TERMINAL },
  )
}

// Selects, by script, from the first item at column `from` to the last at
// column `to` of the row holding the blocks. Returns the row's number.
function selectBlocks(page, from, to) {
  return page.evaluate(
    ({ from, to, overlay }) => {
      const row = [...document.querySelector(overlay).querySelectorAll("[data-row]")].find((r) => (r.textContent || "").includes("█"))
      if (!row) return null
      const at = (col) => [...row.children].find((i) => Number(i.dataset.col) === col)
      const first = at(from)
      const last = at(to)
      if (!first || !last) return null
      const selection = window.getSelection()
      selection.setBaseAndExtent(first.firstChild, 0, last.firstChild, last.firstChild.length)
      return Number(row.dataset.row)
    },
    { from, to, overlay: S.OVERLAY },
  )
}

// Selects, by script, from column `fromCol` of the first row whose text starts
// with `fromText` to the end of column `toCol` of the first row whose text
// starts with `toText`, through the items' text. Returns the two rows' numbers.
function selectCells(page, fromText, fromCol, toText, toCol) {
  return page.evaluate(
    ({ fromText, fromCol, toText, toCol, overlay }) => {
      const rows = [...document.querySelector(overlay).querySelectorAll("[data-row]")]
      const rowOf = (text) => rows.find((r) => (r.textContent || "").startsWith(text))
      const point = (row, col, after) => {
        const item = [...row.children].find((i) => Number(i.dataset.col) <= col && col < Number(i.dataset.col) + Number(i.dataset.cells))
        if (!item) return null
        const text = item.firstChild
        if (item.dataset.kind === "glyph") return [text, after ? text.length : 0]
        return [text, col - Number(item.dataset.col) + (after ? 1 : 0)]
      }
      const from = rowOf(fromText)
      const to = rowOf(toText)
      const start = from && point(from, fromCol, false)
      const end = to && point(to, toCol, true)
      if (!start || !end) return null
      window.getSelection().setBaseAndExtent(start[0], start[1], end[0], end[1])
      return [Number(from.dataset.row), Number(to.dataset.row)]
    },
    { fromText, fromCol, toText, toCol, overlay: S.OVERLAY },
  )
}

// The text a copy gives while the wrapped line is selected, by script, from the
// start of its first screen row to the end of its last.
function copiedWrappedLine(page) {
  return page.evaluate(
    ({ overlay }) => {
      const rows = [...document.querySelector(overlay).querySelectorAll("[data-row]")]
      const text = (r) => (r.textContent || "")
      const start = rows.findIndex((r, i) => i > 0 && text(r).startsWith("0123456789") && text(rows[i - 1]).startsWith("plain text"))
      if (start < 0) return { found: false }
      let end = start
      let total = text(rows[start]).length
      while (total < 100 && rows[end + 1]) total += text(rows[++end]).length
      const first = rows[start].firstElementChild.firstChild
      const lastItem = rows[end].lastElementChild.firstChild
      window.getSelection().setBaseAndExtent(first, 0, lastItem, lastItem.length)
      const data = new DataTransfer()
      const event = new ClipboardEvent("copy", { clipboardData: data, bubbles: true, cancelable: true })
      document.querySelector(overlay).dispatchEvent(event)
      return { found: true, rowsSpanned: end - start + 1, text: data.getData("text/plain"), prevented: event.defaultPrevented }
    },
    { overlay: S.OVERLAY },
  )
}

async function atScale(ctx, H, scale) {
  const dev = await S.phoneOnTerminal(ctx, H, { scale })
  const dpr = await dev.page.evaluate(() => window.devicePixelRatio)
  H.expect(Math.abs(dpr - scale) < 0.001, `this phone should be at device scale ${scale}; the page reports ${dpr}`)
  await S.runInTerminal(H, dev, PROGRAM, READY)
  await H.sleep(400)
  await S.enterSelectMode(H, dev)
  await H.dismissOwnToasts(dev, "the notice that output is paused")
  await H.frames(dev.page)
  const grid = await S.ptySizeAsLaidOut(H, dev, TTY)

  const tag = `at scale ${scale}`
  const errors = await gridErrors(dev.page, grid)
  H.expect(errors.items > 0, `the overlay ${tag} should hold items; it holds none`)
  ctxLog(ctx, scale, `${errors.items} items on a ${grid.cols}x${grid.rows} grid: worst left edge ${errors.worstX.err.toFixed(3)} device px (${errors.worstX.at}), worst row top ${errors.worstY.err.toFixed(3)} device px (${errors.worstY.at})`)
  H.expect(errors.worstX.err <= LIMIT, `an item's left edge ${tag} should lie within ${LIMIT} device pixel of its column; the worst is ${errors.worstX.err.toFixed(3)} (${errors.worstX.at})`)
  H.expect(errors.worstY.err <= LIMIT, `a row's top ${tag} should lie within ${LIMIT} device pixel of its row; the worst is ${errors.worstY.err.toFixed(3)} (${errors.worstY.at})`)

  const hit = await carets(dev.page, grid)
  ctxLog(ctx, scale, `${hit.sampled} cell centres sampled with caretRangeFromPoint, ${hit.misses.length} outside their item`)
  H.expect(hit.sampled > 0 && hit.misses.length === 0, `a caret asked for at a cell's centre ${tag} should land in that cell's item; ${hit.misses.length} of ${hit.sampled} did not (${hit.misses.slice(0, 3).join("; ")})`)

  // Reported after the copy below has been tried, so a failure here hides nothing.
  const edgeProblem = await edges(ctx, H, dev, grid, scale)

  const copied = await copiedWrappedLine(dev.page)
  H.expect(copied.found, `the wrapped line ${tag} should be on the screen, after "plain text line"`)
  ctxLog(ctx, scale, `the wrapped line spans ${copied.rowsSpanned} rows and copies as ${copied.text.length} characters`)
  H.expect(copied.prevented && copied.text === LONG, `copying the wrapped line ${tag} should give the unwrapped line of ${LONG.length} characters; it gave ${JSON.stringify(copied.text)}`)
  H.expect(edgeProblem === null, edgeProblem)
  return dev
}

// Two selections of the blocks, each with the picture taken before it: the
// highlight's edges against the blocks' own.
async function edges(ctx, H, dev, grid, scale) {
  const tag = `at scale ${scale}`
  const boxes = await S.readBoxes(dev.page)
  const ratio = (await dev.page.evaluate(() => window.devicePixelRatio)) || boxes.dpr
  const cellW = boxes.width / grid.cols
  const cellH = boxes.height / grid.rows
  await dev.page.evaluate(() => window.getSelection().removeAllRanges())
  await H.frames(dev.page)
  const plain = await S.shot(dev.page)
  const worst = { x: 0, y: 0 }
  // What the highlight reads over plain background, taken in a blank cell inside the first selection.
  let full = null
  // Columns 0 to 2 (left edge of the first block, right edge of the second) and
  // 4 to 6 (both edges of the group of three).
  for (const [from, to, blank] of [
    [0, 2, 1],
    [4, 6, null],
  ]) {
    const row = await selectBlocks(dev.page, from, to)
    H.expect(row !== null, `the row of blocks ${tag} should be on the screen with items at columns ${from} and ${to}`)
    await H.frames(dev.page)
    const selected = await S.shot(dev.page)
    const band = {
      top: Math.round((boxes.top + row * cellH) * ratio),
      bottom: Math.round((boxes.top + (row + 1) * cellH) * ratio),
      left: Math.round((boxes.left + from * cellW) * ratio) - 12,
      right: Math.round((boxes.left + (to + 1) * cellW) * ratio) + 12,
    }
    // A blank cell inside the highlight is plain background in the first
    // picture, so the highlight's height shows against it; with no blank cell
    // the height is read in the middle of a block, where it is the block's own.
    const probeCol = blank ?? to
    const probeX = Math.round((boxes.left + (probeCol + 0.5) * cellW) * ratio)
    const blockX = Math.round((boxes.left + (from + 0.5) * cellW) * ratio)
    const found = await S.highlightAgainstBlocks(dev.page, plain, selected, band, probeX, blockX)
    H.expect(found.highlight, `selecting columns ${from} to ${to} of the blocks ${tag} should highlight them; no pixel changed`)
    const scaleToPx = found.width / boxes.innerWidth
    const wantLeft = found.blocks.find((b) => Math.abs(b[0] - (boxes.left + from * cellW) * scaleToPx) <= 3)
    const wantRight = found.blocks.find((b) => Math.abs(b[1] - (boxes.left + (to + 1) * cellW) * scaleToPx) <= 3)
    H.expect(wantLeft && wantRight, `the drawn blocks ${tag} should start at column ${from} and end after column ${to}; the picture shows runs ${JSON.stringify(found.blocks)}`)
    if (blank !== null) full = found.selectedAcross[probeX - found.bandLeft] - found.plainAcross[probeX - found.bandLeft]
    H.expect(full > 20, `the highlight over a blank cell ${tag} should be visible against the background; it adds ${full}`)
    // The highlight's right end lies over plain background, where a pixel it
    // half covers gains half of what the full highlight adds, so its overshoot
    // past the block is the coverage added up rather than the number of pixels
    // touched.
    let over = 0
    for (let x = wantRight[1]; x < wantRight[1] + 8; x++) {
      const at = x - found.bandLeft
      if (found.plainAcross[at] < 10) over += Math.min(1, Math.max(0, found.selectedAcross[at] - found.plainAcross[at]) / full)
    }
    const left = Math.abs(found.highlight[0] - wantLeft[0])
    const short = Math.max(0, wantRight[1] - found.highlight[1])
    const right = Math.max(over, short)
    const top = found.blockRows && found.highlightRows ? Math.abs(found.highlightRows[0] - found.blockRows[0]) : Infinity
    const bottom = found.blockRows && found.highlightRows ? Math.abs(found.highlightRows[1] - found.blockRows[1]) : Infinity
    worst.x = Math.max(worst.x, left, right)
    worst.y = Math.max(worst.y, top, bottom)
    ctxLog(ctx, scale, `highlight of columns ${from}-${to} against the blocks: left ${left}, right ${right}, top ${top}, bottom ${bottom} device px`)
  }
  const outside = await outsideSelections(ctx, H, dev, { boxes, ratio, cellW, cellH, plain, scale })
  await dev.page.evaluate(() => window.getSelection().removeAllRanges())
  const problems = []
  if (worst.x > LIMIT || worst.y > LIMIT) {
    problems.push(`the highlight's edges ${tag} should lie within ${LIMIT} device pixel of the drawn blocks' edges; the worst is ${worst.x.toFixed(2)} across and ${worst.y} down`)
  }
  problems.push(...outside)
  return problems.length ? problems.join("; ") : null
}

// Selections that end inside a row, run across rows, start on a glyph before a
// run, and cover a wide character alone: the highlight over the cells past each
// selected row's last selected cell (none, the blank after a line's last
// character included), the most the highlight adds to a pixel of plain
// background (one highlight's, never two over each other), and for the wide
// character where its highlight starts and stops (on its two cells' edges). What
// one highlight adds is taken from the first selection, in the blank between its
// two words, which lies inside one item.
async function outsideSelections(ctx, H, dev, { boxes, ratio, cellW, cellH, plain, scale }) {
  const tag = `at scale ${scale}`
  const x = (col) => Math.round((boxes.left + col * cellW) * ratio)
  const problems = []
  let one = null
  for (const { what, from, to, wantEdges } of [
    { what: "two words of a line", from: ["plain text", 0], to: ["plain text", 9] },
    { what: "the blocks' row and the check mark's row", from: [BLOCK_ROW, 0], to: [MARKED, MARKED.length - 1] },
    { what: "a wide character", from: [WIDE_ROW, 0], to: [WIDE_ROW, 1], wantEdges: true },
  ]) {
    const rows = await selectCells(dev.page, from[0], from[1], to[0], to[1])
    H.expect(rows !== null, `the rows to select for ${what} ${tag} should be on the screen`)
    await H.frames(dev.page)
    const selected = await S.shot(dev.page)
    const bands = []
    H.expect(rows[1] - rows[0] <= 1, `the rows to select for ${what} ${tag} should be one row or two beside each other; they are rows ${rows[0]} and ${rows[1]}`)
    for (let row = rows[0]; row <= rows[1]; row++) {
      const end = row === rows[1] ? to[1] + 1 : ROW_ENDS[from[0]]
      bands.push({
        row,
        top: Math.round((boxes.top + row * cellH) * ratio),
        bottom: Math.round((boxes.top + (row + 1) * cellH) * ratio),
        left: x(row === rows[0] ? from[1] : 0),
        end: x(end),
        right: Math.round((boxes.left + boxes.width) * ratio),
        edges: wantEdges === true,
      })
    }
    // The blank at column 5 of "plain text line", in the middle of its row.
    const probe = { x: Math.round((boxes.left + 5.5 * cellW) * ratio), y: Math.round((boxes.top + (rows[0] + 0.5) * cellH) * ratio) }
    const found = await S.highlightOutside(dev.page, plain, selected, bands, one, probe)
    one = found.one
    H.expect(one > 20, `the highlight over the blank between two words ${tag} should be visible against the background; it adds ${one}`)
    found.rows.forEach((f, i) => {
      const b = bands[i]
      ctxLog(ctx, scale, `selecting ${what}, row ${b.row}: ${f.past.toFixed(2)} device px of highlight past its last selected cell${f.pastAt === null ? "" : ` (from x ${f.pastAt}, the cell edge at ${b.end})`}, most added over background ${f.brightest.toFixed(1)} against one highlight's ${one.toFixed(1)}`)
      if (b.edges) {
        ctxLog(ctx, scale, `selecting ${what}: highlight from x ${f.first} to ${f.last}, the cells from ${b.left} to ${b.end}`)
        const off = f.first === null ? Infinity : Math.max(Math.abs(f.first - b.left), Math.abs(f.last - b.end))
        if (off > LIMIT) problems.push(`selecting ${what} ${tag} should highlight its cells from x ${b.left} to ${b.end} within ${LIMIT} device pixel; the highlight runs from x ${f.first} to ${f.last}`)
      }
      if (f.past > LIMIT) problems.push(`selecting ${what} ${tag} should highlight nothing past row ${b.row}'s last selected cell; ${f.past.toFixed(2)} device px of highlight lie past it, from x ${f.pastAt} where the cell ends at ${b.end}`)
      if (f.brightest > one + BRIGHTER) problems.push(`selecting ${what} ${tag} should lay one highlight over each cell; at x ${f.brightestAt} of row ${b.row} plain background gains ${f.brightest.toFixed(1)} where one highlight adds ${one.toFixed(1)}, so two highlights lie over each other`)
    })
  }
  return problems
}


const ctxLog = (ctx, scale, line) => ctx.log(`scale ${scale}: ${line}`)

module.exports = {
  protects:
    "At device scales 2, 3 and 2.625 the select-text overlay's items and rows sit within one device pixel of the terminal's cells, a caret asked for at a cell's middle lands in that cell's item, a selection's highlight starts and ends within one device pixel of the drawn blocks and of a wide character's two cells, lies over no cell past a row's last selected cell and nowhere over another highlight, and copying a wrapped line gives the unwrapped line.",
  async run(ctx, H) {
    S.removeAfter(ctx, H, READY, TTY)
    // Every scale is measured before the check says which failed, so the
    // numbers of the others are in its result either way.
    const failures = []
    for (const scale of SCALES) {
      try {
        const dev = await atScale(ctx, H, scale)
        await dev.context.close()
      } catch (error) {
        if (!(error instanceof H.CheckFailure)) throw error
        failures.push(error.message)
      }
    }
    H.expect(failures.length === 0, failures.join("; and "))
  },
}
