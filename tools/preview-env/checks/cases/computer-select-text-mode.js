// The select-text mode on a computer with a mouse and no touch: its entry in the
// pane header's menu, a real mouse drag, double-click and triple-click selecting
// the overlay's text with the highlight on the drawn cells at device scales 1,
// 1.25 and 2, the browser's own copy, the terminal's copy chords and a drag out
// of the selection into a plain or a rich-text field giving the terminal's text,
// each copy confirmed, Copy and Done in the header, nothing the mouse or the
// keyboard does reaching a program that has taken the mouse until the mode ends,
// when the keyboard is the terminal's again, and with an agent and its terminal
// split on screen, the mode living on the part typing goes to.
const S = require("../selectText.js")
const { standaloneRow } = require("../terminalRows.js")

const SCRIPT = "/tmp/select-desk.sh"
const READY = "/tmp/select-desk-ready"
const SIZE = "/tmp/select-desk-size"
const INPUT = "/tmp/select-desk-input"
const STOP = "/tmp/select-desk-stop"
const LIMIT = 1 // device pixels
// Longer than any row the computer's terminal has, so it wraps.
const LONG = "0123456789".repeat(40)
const BLOCK_ROW = "█ █ ███ █"
const MARKED = "✓ check mark"
const WIDE_ROW = "中 wide"
// The column after the last character of the blocks' row.
const BLOCK_ROW_END = 9
// How much brighter than one highlight a pixel over plain background may read
// (of 255) before it counts as two highlights over each other.
const BRIGHTER = 4

// Prints a known screen from the first row, with an empty row above the blocks
// so no letter's ink lies over their edge, takes the mouse (button reports in the
// SGR encoding), and writes every byte it is sent to INPUT until STOP exists.
const PROGRAM = `sleep 1
stty size > ${SIZE}
printf '\\033[2J\\033[1;1H'
printf 'plain text line\\n${LONG}\\n\\n${BLOCK_ROW}\\n${MARKED}\\n${WIDE_ROW}\\nend\\n'
printf '\\033[?1000h\\033[?1006h'
stty -echo -icanon
: > ${INPUT}
touch ${READY}
while [ ! -e ${STOP} ]; do
  IFS= read -r -n1 -t 0.2 -d '' c && printf '%s' "$c" >> ${INPUT}
done
printf '\\033[?1006l\\033[?1000l'
stty sane
rm -f ${STOP}
`

// What the program has been sent, with control bytes shown as ^X.
const received = (H) => H.lib.containerSh(`cat -v ${INPUT} 2>/dev/null || true`)

const overlayOn = (page) => page.evaluate((overlay) => document.querySelector(`${overlay} [data-row]`) !== null, S.OVERLAY)

// The terminal's screen in CSS pixels and the cell grid the shell was told.
async function geometry(H, page) {
  const grid = S.ptySize(H, SIZE)
  const box = await page.evaluate((terminal) => {
    const screen = [...document.querySelectorAll(`${terminal} .xterm-screen`)].find((s) => s.getBoundingClientRect().width > 0)
    const r = screen.getBoundingClientRect()
    return { left: r.left, top: r.top, width: r.width, height: r.height, innerWidth: window.innerWidth, dpr: window.devicePixelRatio }
  }, S.TERMINAL)
  return { ...box, ...grid, cellW: box.width / grid.cols, cellH: box.height / grid.rows }
}

// The point `frac` of the way across cell `col` of screen row `row`, half way down.
const at = (g, row, col, frac = 0.5) => ({ x: g.left + (col + frac) * g.cellW, y: g.top + (row + 0.5) * g.cellH })

// The overlay row whose text starts with `text`.
function overlayRow(page, text) {
  return page.evaluate(
    ({ overlay, text }) => {
      const rows = [...document.querySelector(overlay).querySelectorAll("[data-row]")]
      const row = rows.find((r) => (r.textContent || "").startsWith(text))
      return row ? Number(row.dataset.row) : null
    },
    { overlay: S.OVERLAY, text },
  )
}

// A real drag with the mouse: pressed a quarter into the first cell, let go
// three quarters into the last, so the selection covers both.
async function drag(H, dev, g, from, to) {
  const a = at(g, from[0], from[1], 0.25)
  const b = at(g, to[0], to[1], 0.75)
  await dev.page.mouse.move(a.x, a.y)
  await dev.page.mouse.down()
  await dev.page.mouse.move(b.x, b.y, { steps: 12 })
  await dev.page.mouse.up()
  await H.frames(dev.page)
}

const clearSelection = async (H, dev) => {
  await dev.page.evaluate(() => window.getSelection().removeAllRanges())
  await H.frames(dev.page)
}

// What the clipboard holds after `copy` runs, with a stand-in written first so
// a copy that wrote nothing cannot pass for one that did.
async function copied(dev, copy) {
  await dev.page.evaluate(() => navigator.clipboard.writeText("nothing was copied"))
  await copy()
  return dev.page.evaluate(() => navigator.clipboard.readText())
}

// The platform's copy shortcut: the key press, carrying the editing command the
// browser runs for it unless the page cancels the press.
async function copyShortcut(dev) {
  const page = dev.page
  await page.keyboard.down("Control")
  await page.keyboard.down("c", { commands: ["copy"] })
  await page.keyboard.up("c")
  await page.keyboard.up("Control")
}

// The right-click menu's Copy runs the browser's copy command on the selection;
// the menu itself is the browser's and headless Chromium draws none.
const copyCommand = (dev) => dev.page.evaluate(() => document.execCommand("copy"))

const headerButton = (name) => ({ name, selector: "button", within: "header" })

// The confirmation every copy made in the mode raises, closed once seen.
async function confirmed(H, dev, what) {
  await H.until(async () => (await H.liveToasts(dev.page)).some((t) => /^Copied the selected text/.test(t)) || null, `the toast confirming ${what}`)
  await H.dismissOwnToasts(dev, `the toast confirming ${what}`)
  await H.until(async () => !(await H.liveToasts(dev.page)).some((t) => /^Copied/.test(t)), `the toast confirming ${what} to close`)
}

// A copy chord the terminal copies on, pressed by physical key, and whether the
// page kept the press from the browser.
async function chord(dev, modifiers, code) {
  const page = dev.page
  await page.evaluate(() => {
    window.__checkLastKey = null
    if (window.__checkKeyWatch) return
    window.__checkKeyWatch = true
    window.addEventListener("keydown", (e) => {
      window.__checkLastKey = { code: e.code, prevented: e.defaultPrevented }
    })
  })
  for (const m of modifiers) await page.keyboard.down(m)
  await page.keyboard.press(code)
  for (const m of [...modifiers].reverse()) await page.keyboard.up(m)
  return page.evaluate(() => window.__checkLastKey)
}

// What a drop target receives when a real mouse drag that starts at `from` is
// dropped on it: a plain text field, or a rich-text field that takes the drag's
// rich text when it carries any, laid over the page for the drop and removed
// after. For the rich-text field, also whether every character it received
// shows in the field's own colour. Headless Chromium runs a drag only while
// the page intercepts it, so the drag is intercepted and then dropped with the
// data the browser gave it, whose flavours are returned too.
async function draggedText(dev, from, target) {
  const page = dev.page
  const to = await page.evaluate((rich) => {
    const field = document.createElement(rich ? "div" : "textarea")
    if (rich) field.contentEditable = "true"
    field.id = "check-drop-field"
    Object.assign(field.style, { position: "fixed", left: "20px", top: "300px", width: "200px", height: "80px", zIndex: "2147483647", color: "rgb(1, 2, 3)", background: "white" })
    document.body.appendChild(field)
    const r = field.getBoundingClientRect()
    return { x: r.x + r.width / 2, y: r.y + r.height / 2 }
  }, target === "rich")
  await page.setDragInterception(true)
  try {
    const data = await Promise.race([page.mouse.drag(from, to), new Promise((resolve) => setTimeout(() => resolve(null), 3000))])
    if (data === null) {
      await page.mouse.up()
      return null
    }
    await page.mouse.dragEnter(to, data)
    await page.mouse.dragOver(to, data)
    await page.mouse.drop(to, data)
    await page.mouse.up()
    const types = (data.items || []).map((item) => item.mimeType)
    const got = await page.evaluate(() => {
      const field = document.getElementById("check-drop-field")
      if (field.tagName === "TEXTAREA") return { text: field.value, visible: true }
      const own = getComputedStyle(field).color
      const walker = document.createTreeWalker(field, NodeFilter.SHOW_TEXT)
      let visible = true
      for (let node = walker.nextNode(); node; node = walker.nextNode()) {
        if (node.textContent.trim() !== "" && getComputedStyle(node.parentElement).color !== own) visible = false
      }
      return { text: field.innerText, visible }
    })
    return { ...got, types }
  } finally {
    await page.setDragInterception(false)
    await page.evaluate(() => document.getElementById("check-drop-field")?.remove())
  }
}

async function openHeaderMenu(H, dev, label = "Terminal actions") {
  await H.press(dev, { name: `^${label}$`, selector: "button", within: "header", last: true })
  return H.until(
    () =>
      dev.page.evaluate(() => {
        const items = [...document.querySelectorAll("[role=menuitem]")].filter((e) => e.getBoundingClientRect().width > 0).map((e) => (e.textContent || "").replace(/\s+/g, " ").trim())
        return items.length ? items : null
      }),
    "the pane header's menu to open",
  )
}

async function enterSelectMode(H, dev, label) {
  const items = await openHeaderMenu(H, dev, label)
  H.expect(items.includes("Select text"), `the pane header's menu on a computer with no touch should offer Select text; it offers ${JSON.stringify(items)}`)
  await H.press(dev, { name: "^Select text$", selector: "[role=menuitem]" })
  await S.waitForOverlay(H, dev)
  await H.waitFor(dev.page, () => document.querySelector('[role="menu"]') === null, "the pane's menu to close after Select text")
  const notice = await H.until(async () => (await H.liveToasts(dev.page)).find((t) => /Output is paused/.test(t)) || null, "the notice that output is paused")
  if (notice) await H.dismissOwnToasts(dev, "the notice that output is paused")
}

// Types `key` with nothing pressed first, and says whether the program got it.
async function keyReachesProgram(H, dev, key, before) {
  await dev.page.keyboard.type(key)
  return H.until(() => (received(H) === before + key ? true : null), `the key "${key}" typed after the mode ended to reach the program, which shows focus is back on the terminal; it has been sent ${JSON.stringify(received(H))}`)
}

// Drags over known cells, judged against a picture of the screen: the
// highlight lies within a device pixel of the drawn blocks, nothing past a
// row's last selected cell, one highlight over each cell. Returns what is off.
async function highlights(ctx, H, dev, g) {
  // A drag over the blocks highlights exactly their cells.
  const blocks = await overlayRow(dev.page, BLOCK_ROW)
  H.expect(blocks !== null, `the overlay should hold the row of blocks "${BLOCK_ROW}"`)
  await clearSelection(H, dev)
  const plain = await S.shot(dev.page)
  const ratio = g.dpr
  const px = (col) => Math.round((g.left + col * g.cellW) * ratio)
  const problems = []
  let full = null
  for (const [from, to, blankCol] of [
    [0, 2, 1],
    [4, 6, null],
  ]) {
    await drag(H, dev, g, [blocks, from], [blocks, to])
    const selected = await S.shot(dev.page)
    const band = {
      top: Math.round((g.top + blocks * g.cellH) * ratio),
      bottom: Math.round((g.top + (blocks + 1) * g.cellH) * ratio),
      left: px(from) - 12,
      right: px(to + 1) + 12,
    }
    const probeX = Math.round((g.left + ((blankCol ?? to) + 0.5) * g.cellW) * ratio)
    const blockX = Math.round((g.left + (from + 0.5) * g.cellW) * ratio)
    const found = await S.highlightAgainstBlocks(dev.page, plain, selected, band, probeX, blockX)
    H.expect(found.highlight, `dragging over columns ${from} to ${to} of the blocks should highlight them; no pixel changed`)
    const scaleToPx = found.width / g.innerWidth
    const wantLeft = found.blocks.find((b) => Math.abs(b[0] - (g.left + from * g.cellW) * scaleToPx) <= 3)
    const wantRight = found.blocks.find((b) => Math.abs(b[1] - (g.left + (to + 1) * g.cellW) * scaleToPx) <= 3)
    H.expect(wantLeft && wantRight, `the drawn blocks should start at column ${from} and end after column ${to}; the picture shows runs ${JSON.stringify(found.blocks)}`)
    if (blankCol !== null) full = found.selectedAcross[probeX - found.bandLeft] - found.plainAcross[probeX - found.bandLeft]
    H.expect(full > 20, `the highlight over a blank cell should be visible against the background; it adds ${full}`)
    let over = 0
    for (let x = wantRight[1]; x < wantRight[1] + 8; x++) {
      const i = x - found.bandLeft
      if (found.plainAcross[i] < 10) over += Math.min(1, Math.max(0, found.selectedAcross[i] - found.plainAcross[i]) / full)
    }
    const left = Math.abs(found.highlight[0] - wantLeft[0])
    const right = Math.max(over, Math.max(0, wantRight[1] - found.highlight[1]))
    const top = found.blockRows && found.highlightRows ? Math.abs(found.highlightRows[0] - found.blockRows[0]) : Infinity
    const bottom = found.blockRows && found.highlightRows ? Math.abs(found.highlightRows[1] - found.blockRows[1]) : Infinity
    ctx.log(`scale ${g.dpr}: dragging over columns ${from}-${to} of the blocks: highlight off the blocks' edges by left ${left}, right ${right.toFixed(2)}, top ${top}, bottom ${bottom} device px`)
    if (Math.max(left, right, top, bottom) > LIMIT) problems.push(`dragging over columns ${from} to ${to} of the blocks should highlight within ${LIMIT} device pixel of their edges; it is off by left ${left}, right ${right.toFixed(2)}, top ${top}, bottom ${bottom}`)
  }

  // Drags that end inside a row, run across two rows, and cover a wide
  // character: no highlight past a row's last selected cell, one highlight over
  // each cell, and the wide character's highlight on its two cells' edges.
  const plainRow = await overlayRow(dev.page, "plain text")
  const markedRow = await overlayRow(dev.page, MARKED)
  const wideRow = await overlayRow(dev.page, WIDE_ROW)
  let one = null
  for (const { what, from, to, rowEnd, edges } of [
    { what: "two words of a line", from: [plainRow, 0], to: [plainRow, 9] },
    { what: "the blocks' row and the check mark's row", from: [blocks, 0], to: [markedRow, MARKED.length - 1], rowEnd: BLOCK_ROW_END },
    { what: "a wide character", from: [wideRow, 0], to: [wideRow, 1], edges: true },
  ]) {
    await clearSelection(H, dev)
    await drag(H, dev, g, from, to)
    const selected = await S.shot(dev.page)
    const bands = []
    for (let row = from[0]; row <= to[0]; row++) {
      bands.push({
        row,
        top: Math.round((g.top + row * g.cellH) * ratio),
        bottom: Math.round((g.top + (row + 1) * g.cellH) * ratio),
        left: px(row === from[0] ? from[1] : 0),
        end: px(row === to[0] ? to[1] + 1 : rowEnd),
        right: Math.round((g.left + g.width) * ratio),
        edges: edges === true,
      })
    }
    // The blank at column 5 of "plain text line", in the middle of its row.
    const probe = { x: Math.round((g.left + 5.5 * g.cellW) * ratio), y: Math.round((g.top + (plainRow + 0.5) * g.cellH) * ratio) }
    const found = await S.highlightOutside(dev.page, plain, selected, bands, one, probe)
    one = found.one
    H.expect(one > 20, `the highlight over the blank between two words should be visible against the background; it adds ${one}`)
    found.rows.forEach((f, i) => {
      const b = bands[i]
      ctx.log(`scale ${g.dpr}: dragging over ${what}, row ${b.row}: ${f.past.toFixed(2)} device px of highlight past its last selected cell, most added over background ${f.brightest.toFixed(1)} against one highlight's ${one.toFixed(1)}`)
      if (b.edges) {
        ctx.log(`scale ${g.dpr}: dragging over ${what}: highlight from x ${f.first} to ${f.last}, the cells from ${b.left} to ${b.end}`)
        const off = f.first === null ? Infinity : Math.max(Math.abs(f.first - b.left), Math.abs(f.last - b.end))
        if (off > LIMIT) problems.push(`dragging over ${what} should highlight its cells from x ${b.left} to ${b.end} within ${LIMIT} device pixel; the highlight runs from x ${f.first} to ${f.last}`)
      }
      if (f.past > LIMIT) problems.push(`dragging over ${what} should highlight nothing past row ${b.row}'s last selected cell; ${f.past.toFixed(2)} device px of highlight lie past it, from x ${f.pastAt} where the cell ends at ${b.end}`)
      if (f.brightest > one + BRIGHTER) problems.push(`dragging over ${what} should lay one highlight over each cell; at x ${f.brightestAt} of row ${b.row} plain background gains ${f.brightest.toFixed(1)} where one highlight adds ${one.toFixed(1)}`)
    })
  }

  return problems
}

async function scenario(ctx, H) {
  // The program stops on STOP; a check that fails still lets it end.
  ctx.after(() => H.lib.containerSh(`touch ${STOP}; sleep 1; rm -f ${STOP} ${SCRIPT} ${READY} ${SIZE} ${INPUT}`))
  H.lib.containerSh(`rm -f ${STOP} ${READY} ${INPUT}; cat > ${SCRIPT} <<'EOF'\n${PROGRAM}EOF`)

  const { hash } = await standaloneRow(H)
  const dev = await H.device(ctx, "computer")
  await dev.context.overridePermissions(H.lib.BASE, ["clipboard-read", "clipboard-write", "clipboard-sanitized-write"])
  await H.goto(dev, hash, { ready: S.TERMINAL_READY, what: "the terminal to load on the computer" })
  const state = await H.until(async () => {
    const now = await H.paneState(dev.page)
    return now.card || now.terminal ? now : null
  }, "the terminal or its take-over card to show")
  if (state.card) await H.takeOver(dev)
  else await H.drive(dev)
  await dev.page.evaluate(() => document.fonts.ready)
  await H.sleep(500)
  const touch = await dev.page.evaluate(() => navigator.maxTouchPoints)
  H.expect(touch === 0, `the computer should report no touch points; it reports ${touch}`)

  // The program runs, typed straight into the terminal.
  const terminal = await dev.page.evaluate((selector) => {
    const r = [...document.querySelectorAll(selector)].find((el) => el.getBoundingClientRect().width > 0).getBoundingClientRect()
    return { x: r.x + r.width / 2, y: r.y + r.height / 2 }
  }, S.TERMINAL)
  await dev.page.mouse.click(terminal.x, terminal.y)
  await dev.page.keyboard.type(`bash ${SCRIPT}\n`)
  await H.until(() => H.lib.containerSh(`[ -e ${READY} ] && echo ready || true`).trim() || null, `the program typed into the terminal to create ${READY}`, { timeout: 15000 })
  await H.sleep(300)
  const g = await geometry(H, dev.page)
  ctx.log(`the terminal is ${g.cols}x${g.rows} cells of ${g.cellW.toFixed(3)}x${g.cellH.toFixed(3)} CSS px at device scale ${g.dpr}`)

  // Out of the mode, a click reaches the program, which has the mouse.
  const blank = at(g, 8, 20)
  await dev.page.mouse.click(blank.x, blank.y)
  const report = await H.until(() => (received(H).includes("^[[<0;") ? received(H) : null), "a click on the terminal before the mode to reach the program as a mouse report")
  ctx.log(`out of the mode, a click reached the program as ${report}`)
  H.lib.containerSh(`: > ${INPUT}`)

  await enterSelectMode(H, dev)
  for (const name of ["^Copy selected text$", "^Done selecting text$"]) {
    const shown = await dev.page.evaluate((spec) => {
      const re = new RegExp(spec)
      return [...document.querySelectorAll("header button")].some((b) => re.test(window.__checkNameOf(b)) && b.getBoundingClientRect().width > 0)
    }, name)
    H.expect(shown, `the pane header should show the button named /${name}/ while the mode is on`)
  }

  const problems = await highlights(ctx, H, dev, g)
  const plainRow = await overlayRow(dev.page, "plain text")
  const blocks = await overlayRow(dev.page, BLOCK_ROW)
  await clearSelection(H, dev)
  await drag(H, dev, g, [blocks, 0], [blocks, 2])
  const blockText = await copied(dev, () => copyShortcut(dev))
  H.expect(blockText === "█ █", `the copy shortcut after dragging over columns 0 to 2 of the blocks should copy "█ █"; it copied ${JSON.stringify(blockText)}`)
  await confirmed(H, dev, "the copy shortcut")

  // A double-click selects a word and a triple-click the line, as the browser does.
  await clearSelection(H, dev)
  const word = at(g, plainRow, 7)
  await dev.page.mouse.click(word.x, word.y, { clickCount: 1 })
  await dev.page.mouse.click(word.x, word.y, { clickCount: 2 })
  await H.frames(dev.page)
  const doubled = await copied(dev, () => copyShortcut(dev))
  ctx.log(`a double-click on "text" copies as ${JSON.stringify(doubled)}`)
  H.expect(doubled === "text", `a double-click on "text" in "plain text line" should select the word, which the copy shortcut copies as "text"; it copied ${JSON.stringify(doubled)}`)
  await confirmed(H, dev, "the copy shortcut after a double-click")
  await dev.page.mouse.click(word.x, word.y, { clickCount: 3 })
  await H.frames(dev.page)
  const tripled = await copied(dev, () => copyShortcut(dev))
  ctx.log(`a triple-click on "plain text line" copies as ${JSON.stringify(tripled)}`)
  H.expect(tripled === "plain text line", `a triple-click on "plain text line" should select the line, which the copy shortcut copies as that line with no line break after it; it copied ${JSON.stringify(tripled)}`)
  await confirmed(H, dev, "the copy shortcut after a triple-click")

  // A triple-click on a row a wrapped line continues onto selects the whole line.
  const longRow = await overlayRow(dev.page, "0123456789")
  const lastRow = longRow + Math.ceil(LONG.length / g.cols) - 1
  const lastCol = (LONG.length - 1) % g.cols
  H.expect(lastRow > longRow, `the line of ${LONG.length} characters should wrap across rows of the ${g.cols}-column terminal`)
  await clearSelection(H, dev)
  const continued = at(g, longRow + 1, 3)
  await dev.page.mouse.click(continued.x, continued.y, { clickCount: 3 })
  await H.frames(dev.page)
  const tripledLong = await copied(dev, () => copyShortcut(dev))
  H.expect(tripledLong === LONG, `a triple-click on the second row of the line wrapped across ${lastRow - longRow + 1} rows should select the whole line, which the copy shortcut copies as the unwrapped line of ${LONG.length} characters with no line break after it; it copied ${tripledLong.length} characters: ${JSON.stringify(tripledLong.slice(0, 120))}`)
  await confirmed(H, dev, "the copy shortcut after a triple-click on the wrapped line")
  ctx.log(`a triple-click on a row the wrapped line continues onto copies ${tripledLong.length} characters, the whole line`)

  // A drag that ends at the start of the next row keeps the line break it covers.
  await clearSelection(H, dev)
  const lineStart = at(g, plainRow, 0, 0.25)
  const nextRowStart = at(g, longRow, 0, 0.1)
  await dev.page.mouse.move(lineStart.x, lineStart.y)
  await dev.page.mouse.down()
  await dev.page.mouse.move(nextRowStart.x, nextRowStart.y, { steps: 12 })
  await dev.page.mouse.up()
  await H.frames(dev.page)
  const toRowStart = await copied(dev, () => copyShortcut(dev))
  H.expect(toRowStart === "plain text line\n", `a drag from the start of "plain text line" to the start of the next row should copy the line and the line break after it; it copied ${JSON.stringify(toRowStart)}`)
  await confirmed(H, dev, "the copy shortcut after a drag to the start of a row")
  ctx.log(`a drag to the start of the next row copies ${JSON.stringify(toRowStart)}`)

  // A wrapped line copies as one line, by the shortcut and by the copy command.
  await clearSelection(H, dev)
  await drag(H, dev, g, [longRow, 0], [lastRow, lastCol])
  const byShortcut = await copied(dev, () => copyShortcut(dev))
  H.expect(byShortcut === LONG, `the copy shortcut over a line wrapped across ${lastRow - longRow + 1} rows should copy the unwrapped line of ${LONG.length} characters; it copied ${byShortcut.length} characters: ${JSON.stringify(byShortcut.slice(0, 120))}`)
  await confirmed(H, dev, "the copy shortcut over the wrapped line")
  const byCommand = await copied(dev, () => copyCommand(dev))
  H.expect(byCommand === LONG, `the browser's copy command over the wrapped line should copy the unwrapped line of ${LONG.length} characters; it copied ${byCommand.length} characters: ${JSON.stringify(byCommand.slice(0, 120))}`)
  await confirmed(H, dev, "the browser's copy command")
  ctx.log(`the wrapped line spans ${lastRow - longRow + 1} rows and copies as ${byShortcut.length} characters by the shortcut and by the copy command, each confirmed`)
  H.expect(await overlayOn(dev.page), "the mode should stay on after the browser's own copy")

  // The chords the terminal copies on copy the same text, kept from the
  // browser, which would open its developer tools for one of them.
  for (const [name, modifiers, code] of [
    ["Ctrl+Shift+c", ["Control", "Shift"], "KeyC"],
    ["Ctrl+Insert", ["Control"], "Insert"],
  ]) {
    let key = null
    const byChord = await copied(dev, async () => {
      key = await chord(dev, modifiers, code)
    })
    H.expect(key && key.prevented, `${name} in the mode should be kept from the browser; the page saw ${JSON.stringify(key)}`)
    H.expect(byChord === LONG, `${name} over the wrapped line should copy the unwrapped line of ${LONG.length} characters; it copied ${byChord.length} characters: ${JSON.stringify(byChord.slice(0, 120))}`)
    await confirmed(H, dev, name)
    H.expect(await overlayOn(dev.page), `the mode should stay on after ${name}`)
  }
  ctx.log("Ctrl+Shift+c and Ctrl+Insert each copied the wrapped line as one line, kept from the browser, confirmed, with the mode still on")

  // Text dragged out of the selection carries the same unwrapped line into a
  // plain text field and into a rich-text one, visible in the field's colour.
  for (const [target, what] of [
    ["plain", "a text field"],
    ["rich", "a rich-text field"],
  ]) {
    await clearSelection(H, dev)
    await drag(H, dev, g, [longRow, 0], [lastRow, lastCol])
    const dragged = await draggedText(dev, at(g, longRow, 5), target)
    H.expect(dragged !== null, `a drag out of the selection into ${what} should start`)
    H.expect(dragged.text === LONG, `text dragged out of the selection into ${what} should arrive as the unwrapped line of ${LONG.length} characters; the drag carried ${JSON.stringify(dragged.types)} and the field received ${dragged.text.length} characters: ${JSON.stringify(dragged.text.slice(0, 120))}`)
    H.expect(dragged.visible, `text dragged out of the selection into ${what} should show in the field's own colour; the drag carried ${JSON.stringify(dragged.types)} and some of it arrived styled by the page`)
    ctx.log(`a drag out of the selection into ${what} carried ${JSON.stringify(dragged.types)} and delivered ${dragged.text.length} characters`)
    await H.frames(dev.page)
    H.expect(await overlayOn(dev.page), `the mode should stay on after a drag out of the selection into ${what}`)
  }

  // Nothing the mouse or the keyboard did reached the program; a few more keys
  // and a click do not either.
  await dev.page.keyboard.type("zz")
  await dev.page.mouse.click(blank.x, blank.y)
  await H.sleep(600) // waits for something that must NOT arrive at the program
  const during = received(H)
  H.expect(during === "", `nothing should reach the program while the mode is on; it has been sent ${JSON.stringify(during)}`)
  ctx.log("drags, double- and triple-clicks, clicks and typed keys sent the program nothing while the mode was on")

  H.expect(problems.length === 0, problems.join("; "))

  // Escape leaves, and the keyboard is the terminal's again.
  await dev.page.keyboard.press("Escape")
  await H.until(async () => !(await overlayOn(dev.page)), "the mode to end on Escape")
  await keyReachesProgram(H, dev, "a", "")

  // The header's Copy copies the selection and leaves.
  await enterSelectMode(H, dev)
  await dev.page.mouse.click(word.x, word.y, { clickCount: 1 })
  await dev.page.mouse.click(word.x, word.y, { clickCount: 2 })
  const byButton = await copied(dev, async () => {
    await H.press(dev, headerButton("^Copy selected text$"))
    await H.until(async () => !(await overlayOn(dev.page)), "the mode to end on the header's Copy")
  })
  H.expect(byButton === "text", `the header's Copy after a double-click on "text" should copy "text"; it copied ${JSON.stringify(byButton)}`)
  await H.dismissOwnToasts(dev, "the toast saying the text was copied")
  await keyReachesProgram(H, dev, "b", "a")

  // The header's Done leaves.
  await enterSelectMode(H, dev)
  await H.press(dev, headerButton("^Done selecting text$"))
  await H.until(async () => !(await overlayOn(dev.page)), "the mode to end on the header's Done")
  await keyReachesProgram(H, dev, "c", "ab")

  // The menu's Done selecting text leaves.
  await enterSelectMode(H, dev)
  const items = await openHeaderMenu(H, dev)
  H.expect(items.includes("Done selecting text"), `the pane header's menu should offer Done selecting text while the mode is on; it offers ${JSON.stringify(items)}`)
  await H.press(dev, { name: "^Done selecting text$", selector: "[role=menuitem]" })
  await H.until(async () => !(await overlayOn(dev.page)), "the mode to end on the menu's Done selecting text")
  // The menu hands focus back once its fade has finished, so the key is typed after that.
  await H.waitFor(dev.page, () => document.querySelector('[data-slot$="-backdrop"]') === null, "the menu to be gone")
  await H.sleep(300)
  await keyReachesProgram(H, dev, "d", "abc")
  ctx.log("Escape, the header's Copy and Done, and the menu's Done selecting text each ended the mode with the keyboard back on the terminal")

  // The same highlights at a fractional device scale and at scale 2, each on a
  // computer of its own that takes the terminal over. The window is as wide in
  // CSS pixels, so the grid and the program's screen stay as they are.
  for (const scale of [1.25, 2]) {
    const scaled = await H.device(ctx, "computer", { scale })
    await H.goto(scaled, hash, { ready: S.TERMINAL_READY, what: `the terminal to load on the computer at scale ${scale}` })
    await H.takeOver(scaled)
    await scaled.page.evaluate(() => document.fonts.ready)
    await H.sleep(500)
    const sg = await geometry(H, scaled.page)
    H.expect(Math.abs(sg.dpr - scale) < 0.001, `this computer should be at device scale ${scale}; the page reports ${sg.dpr}`)
    H.expect(sg.cols === g.cols && sg.rows === g.rows, `the terminal at scale ${scale} should keep the ${g.cols}x${g.rows} grid; it is ${sg.cols}x${sg.rows}`)
    await enterSelectMode(H, scaled)
    const off = await highlights(ctx, H, scaled, sg)
    H.expect(off.length === 0, `at device scale ${scale}: ${off.join("; ")}`)
    await scaled.page.keyboard.press("Escape")
    await H.until(async () => !(await overlayOn(scaled.page)), `the mode to end on Escape at scale ${scale}`)
  }

  await splitStack(ctx, H)
}

const SPLIT_AGENT = "add-rate-limits"

// An agent and its terminal split on screen, with the message box on: the mode
// lives on the part typing goes to. Moving the keyboard into the other part with
// Tab ends it, as a press there does, and the agent row's menu in the list turns
// it on in the agent's part, which becomes the part typing goes to, so the
// header shows its Copy and Done, the keyboard is left where the copy chords and
// Escape are the mode's, not in the message box, and Escape leaves.
async function splitStack(ctx, H) {
  const agent = await H.agentId(SPLIT_AGENT)
  ctx.after(async () => {
    const terminals = (await H.lib.get("/api/v1/workspace")).terminals || []
    for (const t of terminals) {
      if (t.owner.kind !== "session" || t.owner.session_id !== agent) continue
      await H.lib.api("DELETE", `/api/v1/sessions/${agent}/terminals/${t.id}?force_connected=true`).catch(() => {})
    }
  })
  await H.lib.api("POST", `/api/v1/sessions/${agent}/terminals`)
  const dev = await H.device(ctx, "computer")
  // The message box on, chosen for this browser; a blank page refuses storage.
  await dev.page.evaluateOnNewDocument(() => {
    if (location.protocol.startsWith("http")) localStorage.setItem("dux:typing-surface", "compose")
  })
  await H.goto(dev, H.agentHash(agent))
  await H.drive(dev)
  const parts = await H.until(
    () =>
      dev.page.evaluate((terminal) => {
        const shown = [...document.querySelectorAll("[data-stack-part]")].filter((p) => p.getBoundingClientRect().height > 0 && p.querySelector(terminal))
        return shown.length === 2 ? shown.map((p) => p.getAttribute("data-stack-part")) : null
      }, S.TERMINAL),
    `${SPLIT_AGENT} to show its terminal split under it`,
    { timeout: 15000 },
  )
  const [agentPart, dockPart] = parts
  await H.until(() => dev.page.evaluate(() => [...document.querySelectorAll('textarea[aria-label="Message"]')].some((t) => t.getBoundingClientRect().height > 0) || null), "the message box to show")
  const centre = (id) =>
    dev.page.evaluate((part) => {
      const r = document.querySelector(`[data-stack-part="${part}"]`).getBoundingClientRect()
      return { x: r.x + r.width / 2, y: r.y + r.height / 2 }
    }, id)
  const overlayIn = (id) => dev.page.evaluate((part, overlay) => document.querySelector(`[data-stack-part="${part}"]`).querySelector(overlay) !== null, id, S.OVERLAY)
  const headerShows = () =>
    dev.page.evaluate(() =>
      ["Copy selected text", "Done selecting text"].every((name) => [...document.querySelectorAll("header button")].some((b) => window.__checkNameOf(b) === name && b.getBoundingClientRect().width > 0)),
    )
  const anyOverlay = () => dev.page.evaluate((overlay) => document.querySelector(overlay) !== null, S.OVERLAY)

  // In the agent's part from the header's menu, then Tab until the keyboard is
  // in the terminal.
  const inAgent = await centre(agentPart)
  await dev.page.mouse.click(inAgent.x, inAgent.y)
  await enterSelectMode(H, dev, "Session actions")
  H.expect(await overlayIn(agentPart), "Select text in the header's menu, with the agent's part typed into, should turn the mode on in the agent's part")
  H.expect(!(await overlayIn(dockPart)), "Select text in the header's menu, with the agent's part typed into, should leave the terminal's part out of the mode")
  H.expect(await headerShows(), "the header should show Copy and Done while the agent's part is in the mode")
  await H.waitFor(dev.page, () => document.querySelector('[data-slot$="-backdrop"]') === null, "the header's menu to be gone")
  let tabs = 0
  let inTerminal = false
  while (!inTerminal && tabs < 40) {
    await dev.page.keyboard.press("Tab")
    tabs += 1
    inTerminal = await dev.page.evaluate((part) => document.activeElement?.closest(`[data-stack-part="${part}"]`) != null, dockPart)
  }
  H.expect(inTerminal, `Tab should reach the terminal's part within 40 presses; the keyboard is on ${await dev.page.evaluate(() => document.activeElement?.outerHTML.slice(0, 120))}`)
  await H.until(async () => !(await anyOverlay()), "the mode to end once Tab moves the keyboard into the terminal's part")
  H.expect(!(await headerShows()), "the header should show neither Copy nor Done once Tab ended the mode")
  ctx.log(`Tab moved the keyboard into the terminal after ${tabs} presses and ended the mode its agent's part was in`)

  // Again in the agent's part, then a press into the terminal.
  await dev.page.mouse.click(inAgent.x, inAgent.y)
  await enterSelectMode(H, dev, "Session actions")
  H.expect(await overlayIn(agentPart), "Select text in the header's menu, with the agent's part pressed again, should turn the mode on in the agent's part")
  const inDock = await centre(dockPart)
  await dev.page.mouse.click(inDock.x, inDock.y)
  await H.until(async () => !(await anyOverlay()), "the mode to end once a press makes the terminal the part typing goes to")
  H.expect(!(await headerShows()), "the header should show neither Copy nor Done once the mode has ended")
  ctx.log("a press into the terminal ended the mode its agent's part was in")

  // From the agent row's menu in the list while the terminal is typed into.
  // The row shows its ⋯ while the mouse is over it. Over the agent's name the
  // row's details open after a moment to the right of the name, over the ⋯, so
  // the mouse goes to the row's right end, past the ⋯ and off the name.
  const marked = await dev.page.evaluate((title) => {
    const name = [...document.querySelectorAll("span,div,p")].find((e) => e.children.length === 0 && (e.textContent || "").trim() === title && e.getBoundingClientRect().x < 300)
    for (let el = name; el; el = el.parentElement) {
      const trigger = [...el.querySelectorAll('button[aria-label="Session actions"]')].find((b) => !b.closest("header"))
      if (trigger) {
        trigger.setAttribute("data-check-row-menu", "")
        const shell = trigger.closest('[data-slot="flat-row-shell"]')
        if (!shell) return { problem: "its ⋯ is in no row" }
        const r = shell.getBoundingClientRect()
        const at = { x: r.right - 1, y: r.y + r.height / 2 }
        const hit = document.elementFromPoint(at.x, at.y)
        if (hit !== shell) return { problem: `the row's right end is covered by ${hit ? hit.outerHTML.slice(0, 120) : "nothing"}` }
        return at
      }
    }
    return { problem: "the row has no ⋯" }
  }, SPLIT_AGENT)
  H.expect(!marked.problem, `the list should show ${SPLIT_AGENT} with its row's menu and room at the row's right end to point at; ${marked.problem}`)
  await dev.page.mouse.move(marked.x, marked.y)
  await H.press(dev, { selector: "[data-check-row-menu]" })
  await H.until(() => dev.page.evaluate(() => [...document.querySelectorAll("[role=menuitem]")].some((e) => e.textContent.trim() === "Select text") || null), "the agent row's menu to offer Select text")
  await H.press(dev, { name: "^Select text$", selector: "[role=menuitem]" })
  await S.waitForOverlay(H, dev)
  await H.waitFor(dev.page, () => document.querySelector('[data-slot$="-backdrop"]') === null, "the row's menu to be gone")
  H.expect(await overlayIn(agentPart), "Select text in the agent row's menu should turn the mode on in the agent's part")
  H.expect(!(await overlayIn(dockPart)), "Select text in the agent row's menu should leave the terminal's part out of the mode")
  H.expect(await headerShows(), "the header should show Copy and Done for the agent's part that the row's menu turned the mode on in")
  await H.dismissOwnToasts(dev, "the notice that output is paused")
  const keyboardOn = await dev.page.evaluate(() => {
    const el = document.activeElement
    const label = el?.getAttribute("aria-label")
    return { typing: el instanceof HTMLTextAreaElement || el instanceof HTMLInputElement, html: el ? `${el.tagName.toLowerCase()}${label ? ` "${label}"` : ""}` : null }
  })
  H.expect(!keyboardOn.typing, `with the message box on, the row's menu should leave the keyboard out of every text field, where the copy chords and Escape are the mode's; it is on ${keyboardOn.html}`)
  const rowChord = await chord(dev, ["Control", "Shift"], "KeyC")
  H.expect(rowChord && rowChord.prevented, `Ctrl+Shift+c in the mode the row's menu turned on should be kept from the browser; the page saw ${JSON.stringify(rowChord)}`)
  await H.until(async () => (await H.liveToasts(dev.page)).some((t) => /^Nothing is selected/.test(t)) || null, "the mode to answer Ctrl+Shift+c with nothing selected")
  await H.dismissOwnToasts(dev, "the toast saying nothing is selected")
  await dev.page.keyboard.press("Escape")
  await H.until(async () => !(await anyOverlay()), "the mode the row's menu turned on to end on one Escape")
  ctx.log(`the agent row's menu turned the mode on in the agent's part, the header showed its Copy and Done, the keyboard was on ${keyboardOn.html}, where Ctrl+Shift+c was the mode's, and one Escape ended it`)
}

module.exports = {
  protects:
    "On a computer with a mouse and no touch, the pane header's menu offers Select text; with the mode on, a real mouse drag highlights exactly the drawn cells at device scales 1, 1.25 and 2, a double-click copies a word and a triple-click a whole line, a wrapped one included, with no line break after it, a drag to the start of the next row keeps the line break it covers, the copy shortcut, the browser's copy command, Ctrl+Shift+c, Ctrl+Insert and a drag out of the selection into a plain or a rich-text field give a wrapped line as one line, each copy is confirmed and the chords are kept from the browser, the header shows Copy and Done, nothing the mouse or keyboard does reaches a program that has taken the mouse while a click outside the mode does, Escape, the header's Copy and Done and the menu's Done selecting text each end the mode with the keyboard back on the terminal, and with an agent and its terminal split on screen and the message box on, Tab into the terminal or a press there ends the agent part's mode, while the agent row's menu turns the mode on in the agent's part with the header's Copy and Done shown, the keyboard out of the message box where Ctrl+Shift+c is the mode's, and one Escape ending it.",
  run: scenario,
}
