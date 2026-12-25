// A real mouse over a program that has taken the mouse, on a computer: a plain
// drag selects exactly the dragged text and sends the program nothing; a click
// reaches it on release at the pressed cell, though let go in the next cell, and
// clears the selection; double and triple clicks, the wheel and the middle
// button reach it; a drag with the middle button held reaches the program whole,
// every move and release after its press; a drag inside a link after a right
// click on it opens nothing, and a click on it still opens it; Shift with a drag
// sends the program the whole drag from the press, without the Shift bit; with
// no program tracking the mouse a drag inside the link selects and opens
// nothing, and a click on it opens it; in the default encoding, where xterm
// clears nothing itself, the selection stays until the wheel reaches the
// program, which clears it. With ui.drag_selects_text off, a plain press
// reaches the program at once and Shift with a drag selects.
const S = require("../selectText.js")
const { standaloneRow } = require("../terminalRows.js")

const SCRIPT = "/tmp/drag-select.sh"
const READY = "/tmp/drag-select-ready"
const SIZE = "/tmp/drag-select-size"
const INPUT = "/tmp/drag-select-input"
const STOP = "/tmp/drag-select-stop"
const STAND_IN = "nothing was copied"
const LINK = "https://example.com/drag-select-check"

// Prints "hello world" on the first row and a link reading "linktext" on the
// third, takes the mouse with button-event tracking (presses, releases and moves
// with a button held) in the SGR encoding, or the default one when its argument
// is "default", and writes every byte it is sent to INPUT until STOP exists.
const PROGRAM = `sleep 1
stty size > ${SIZE}
printf '\\033[2J\\033[1;1H'
printf 'hello world\\nsecond row\\n'
printf '\\033]8;;${LINK}\\033\\\\linktext\\033]8;;\\033\\\\\\n'
printf '\\033[?1002h'
[ "$1" = default ] || printf '\\033[?1006h'
stty -echo -icanon
: > ${INPUT}
touch ${READY}
while [ ! -e ${STOP} ]; do
  IFS= read -r -n1 -t 0.2 -d '' c && printf '%s' "$c" >> ${INPUT}
done
printf '\\033[?1006l\\033[?1002l'
stty sane
rm -f ${STOP}
`

// What the program has been sent, with control bytes shown as ^X.
const received = (H) => H.lib.containerSh(`cat -v ${INPUT} 2>/dev/null || true`)
const forget = (H) => H.lib.containerSh(`: > ${INPUT}`)

async function geometry(H, page) {
  const grid = S.ptySize(H, SIZE)
  const box = await page.evaluate((terminal) => {
    const screen = [...document.querySelectorAll(`${terminal} .xterm-screen`)].find((s) => s.getBoundingClientRect().width > 0)
    const r = screen.getBoundingClientRect()
    return { left: r.left, top: r.top, width: r.width, height: r.height }
  }, S.TERMINAL)
  return { ...box, ...grid, cellW: box.width / grid.cols, cellH: box.height / grid.rows }
}

// The point `frac` of the way across cell `col` of screen row `row`, half way
// down, and the SGR report of the left button there (1-based cells).
const at = (g, row, col, frac = 0.5) => ({ x: g.left + (col + frac) * g.cellW, y: g.top + (row + 0.5) * g.cellH })
const sgr = (code, row, col, end) => `^[[<${code};${col + 1};${row + 1}${end}`

// The SGR reports in `text` that break a press's pairing: a move with a button
// held, or a release, for a button the program was not sent a press for, and a
// press it was never sent the release of.
function unpaired(text) {
  const down = new Set()
  const wrong = []
  for (const [report, code, end] of text.matchAll(/\^\[\[<(\d+);\d+;\d+([Mm])/g)) {
    const bits = Number(code)
    if (bits & 64) continue
    const button = bits & 3
    if (end === "m") {
      if (!down.delete(button)) wrong.push(report)
    } else if (bits & 32) {
      if (button !== 3 && !down.has(button)) wrong.push(report)
    } else {
      down.add(button)
    }
  }
  return [...wrong, ...[...down].map((button) => `button ${button} pressed and never released`)]
}

async function dragAcross(dev, a, b) {
  await dev.page.mouse.move(a.x, a.y)
  await dev.page.mouse.down()
  await dev.page.mouse.move(b.x, b.y, { steps: 12 })
  await dev.page.mouse.up()
}

const clipboard = (dev) => dev.page.evaluate(() => navigator.clipboard.readText())
const copied = (H, dev, what) =>
  H.until(async () => {
    const text = await clipboard(dev)
    return text === STAND_IN ? null : text
  }, what)

// Installed into every page before the app runs: records the links the page
// opens, which a real browser would turn into tabs.
function recordOpens() {
  window.__opened = []
  window.open = (...args) => {
    window.__opened.push(String(args[0]))
    return null
  }
}
const opened = (dev) => dev.page.evaluate(() => window.__opened)
const standIn = (dev) => dev.page.evaluate((text) => navigator.clipboard.writeText(text), STAND_IN)

async function copyShortcut(dev) {
  const page = dev.page
  await page.keyboard.down("Control")
  await page.keyboard.down("Shift")
  await page.keyboard.press("KeyC")
  await page.keyboard.up("Shift")
  await page.keyboard.up("Control")
}

// The computer on the seeded standalone terminal, driving it, with the program
// typed into the terminal and running.
async function openProgram(ctx, H, dev, hash, encoding = "") {
  await H.goto(dev, hash, { ready: S.TERMINAL_READY, what: "the terminal to load on the computer" })
  const state = await H.until(async () => {
    const now = await H.paneState(dev.page)
    return now.card || now.terminal ? now : null
  }, "the terminal or its take-over card to show")
  if (state.card) await H.takeOver(dev)
  else await H.drive(dev)
  await dev.page.evaluate(() => document.fonts.ready)
  await H.sleep(500)
  const terminal = await dev.page.evaluate((selector) => {
    const r = [...document.querySelectorAll(selector)].find((el) => el.getBoundingClientRect().width > 0).getBoundingClientRect()
    return { x: r.x + r.width / 2, y: r.y + r.height / 2 }
  }, S.TERMINAL)
  await dev.page.mouse.click(terminal.x, terminal.y)
  H.lib.containerSh(`rm -f ${READY}`)
  await dev.page.keyboard.type(`bash ${SCRIPT} ${encoding}\n`)
  await H.until(() => H.lib.containerSh(`[ -e ${READY} ] && echo ready || true`).trim() || null, `the program typed into the terminal to create ${READY}`, { timeout: 15000 })
  await H.sleep(300)
  return geometry(H, dev.page)
}

async function stopProgram(H) {
  H.lib.containerSh(`touch ${STOP}`)
  await H.until(() => (H.lib.containerSh(`[ -e ${STOP} ] && echo running || echo stopped`).trim() === "stopped" ? true : null), "the program to stop")
}

async function scenario(ctx, H) {
  const before = await H.lib.get("/api/v1/bootstrap")
  // Registered before the first change, so an interrupt in between still runs it.
  ctx.after(async () => {
    H.lib.containerSh(`touch ${STOP}; sleep 1; rm -f ${STOP} ${SCRIPT} ${READY} ${SIZE} ${INPUT}`)
    await H.lib.api("PATCH", "/api/v1/config/settings", { ui: { drag_selects_text: before.drag_selects_text } })
  })
  H.expect(before.drag_selects_text === true, `ui.drag_selects_text should be on by default; the server says ${before.drag_selects_text}`)
  H.lib.containerSh(`rm -f ${STOP} ${READY} ${INPUT}; cat > ${SCRIPT} <<'EOF'\n${PROGRAM}EOF`)

  const { hash } = await standaloneRow(H)
  const dev = await H.device(ctx, "computer")
  await dev.page.evaluateOnNewDocument(recordOpens)
  await dev.context.overridePermissions(H.lib.BASE, ["clipboard-read", "clipboard-write", "clipboard-sanitized-write"])
  let g = await openProgram(ctx, H, dev, hash)
  ctx.log(`the terminal is ${g.cols}x${g.rows} cells of ${g.cellW.toFixed(3)}x${g.cellH.toFixed(3)} CSS px`)
  const hello = [at(g, 0, 0, 0.25), at(g, 0, 4, 0.75)]
  const blank = { row: 6, col: 20 }

  // A plain drag over "hello" copies exactly "hello" and sends the program nothing.
  await standIn(dev)
  await dragAcross(dev, ...hello)
  const dragged = await H.until(async () => {
    const text = await clipboard(dev)
    return text === STAND_IN ? null : text
  }, "a plain drag over \"hello\" to copy what it selected")
  H.expect(dragged === "hello", `a plain drag over "hello" should select and copy exactly "hello"; it copied ${JSON.stringify(dragged)}`)
  await H.sleep(500) // waits for something that must NOT arrive at the program
  H.expect(received(H) === "", `a plain drag should send the program nothing; it has been sent ${JSON.stringify(received(H))}`)
  await H.dismissOwnToasts(dev, "the toast saying the text was copied")

  // The selection is still there: the copy shortcut copies it.
  await standIn(dev)
  await copyShortcut(dev)
  const held = await H.until(async () => {
    const text = await clipboard(dev)
    return text === STAND_IN ? null : text
  }, "the copy shortcut to copy the selection the drag left")
  H.expect(held === "hello", `the copy shortcut after the drag should copy "hello"; it copied ${JSON.stringify(held)}`)
  await H.dismissOwnToasts(dev, "the toast saying the text was copied")

  // A click: nothing while the button is down, press and release at the pressed
  // cell once it comes up, though it came up three pixels on, in the next cell.
  const p = at(g, blank.row, blank.col, 0.3)
  const pressAt = at(g, blank.row, blank.col, 0.9)
  const releaseX = pressAt.x + 3
  H.expect(Math.floor((releaseX - g.left) / g.cellW) === blank.col + 1, `the release point should be in the cell after the pressed one; cells are ${g.cellW.toFixed(3)} px wide`)
  await dev.page.mouse.move(pressAt.x, pressAt.y)
  await dev.page.mouse.down()
  await dev.page.mouse.move(releaseX, pressAt.y)
  await H.sleep(500) // waits for something that must NOT arrive while the button is down
  H.expect(received(H) === "", `a held press should send the program nothing until it is released; it has been sent ${JSON.stringify(received(H))}`)
  await dev.page.mouse.up()
  const click = sgr(0, blank.row, blank.col, "M") + sgr(0, blank.row, blank.col, "m")
  await H.until(() => (received(H) === click ? true : null), `the click to reach the program as ${click}; it has been sent ${JSON.stringify(received(H))}`)
  ctx.log(`a click reached the program on release as ${click}`)

  // The click cleared the selection: the copy shortcut copies nothing now.
  await standIn(dev)
  await copyShortcut(dev)
  await H.sleep(500) // waits for a copy that must NOT happen
  const after = await clipboard(dev)
  H.expect(after === STAND_IN, `the click that reached the program should have cleared the selection, so the copy shortcut copies nothing; it copied ${JSON.stringify(after)}`)

  // Double and triple clicks reach it as clicks.
  forget(H)
  await dev.page.mouse.click(p.x, p.y, { clickCount: 1 })
  await dev.page.mouse.click(p.x, p.y, { clickCount: 2 })
  await dev.page.mouse.click(p.x, p.y, { clickCount: 3 })
  await H.until(() => (received(H) === click.repeat(3) ? true : null), `a triple-click to reach the program as three clicks; it has been sent ${JSON.stringify(received(H))}`)

  // The wheel and the middle button reach it.
  forget(H)
  await dev.page.mouse.wheel({ deltaY: 100 })
  await H.until(() => (received(H).includes("^[[<65;") ? true : null), `the wheel to reach the program as a wheel report; it has been sent ${JSON.stringify(received(H))}`)
  forget(H)
  await dev.page.mouse.down({ button: "middle" })
  await H.until(() => (received(H).includes(sgr(1, blank.row, blank.col, "M")) ? true : null), `a middle press to reach the program at once; it has been sent ${JSON.stringify(received(H))}`)
  await dev.page.mouse.up({ button: "middle" })

  // A drag with the middle button held goes to the program whole: the main
  // button's press comes before any of its moves, every press has its release,
  // and nothing is selected.
  await H.sleep(300)
  forget(H)
  await standIn(dev)
  await dev.page.mouse.move(hello[0].x, hello[0].y)
  await dev.page.mouse.down({ button: "middle" })
  await dragAcross(dev, ...hello)
  await dev.page.mouse.up({ button: "middle" })
  const middleRelease = sgr(1, 0, 4, "m")
  // On Linux the middle button also pastes the browser's own selection after it.
  await H.until(() => (received(H).includes(middleRelease) ? true : null), `the middle button's release to reach the program as ${middleRelease}; it has been sent ${JSON.stringify(received(H))}`)
  const chorded = received(H)
  const leftPress = chorded.indexOf(sgr(0, 0, 0, "M"))
  H.expect(leftPress >= 0 && !chorded.slice(0, leftPress).includes("^[[<32;"), `a drag with the middle button held should send the main button's press before any of its moves; it has been sent ${JSON.stringify(chorded)}`)
  H.expect(unpaired(chorded).length === 0, `a drag with the middle button held should pair every move and release with a press; these are not: ${JSON.stringify(unpaired(chorded))} in ${JSON.stringify(chorded)}`)
  await H.sleep(300) // waits for a copy that must NOT happen
  H.expect((await clipboard(dev)) === STAND_IN, "a drag with the middle button held should select and copy nothing")
  ctx.log(`a drag with the middle button held reached the program as ${chorded}`)

  // A right click on the link reaches the program (and pastes); a plain drag
  // inside the link after it then selects, opens nothing and sends nothing, and
  // a click on the link still opens it.
  const link = [at(g, 2, 0, 0.25), at(g, 2, 6, 0.75)]
  await H.sleep(300)
  forget(H)
  await dev.page.mouse.click(link[0].x, link[0].y, { button: "right" })
  await H.until(() => (received(H).includes(sgr(2, 2, 0, "M")) ? true : null), `a right click on the link to reach the program; it has been sent ${JSON.stringify(received(H))}`)
  await H.sleep(500)
  await H.dismissOwnToasts(dev, "any toast the right click's paste raised")
  forget(H)
  await standIn(dev)
  await dragAcross(dev, ...link)
  const fromLink = await copied(H, dev, "a plain drag inside the link to copy what it selected")
  H.expect(fromLink === "linktex", `a plain drag inside the link should copy "linktex"; it copied ${JSON.stringify(fromLink)}`)
  await H.sleep(500) // waits for an open and bytes that must NOT happen
  H.expect((await opened(dev)).length === 0, `a plain drag inside the link after a right click on it should open nothing; it opened ${JSON.stringify(await opened(dev))}`)
  H.expect(received(H) === "", `a plain drag inside the link should send the program nothing; it has been sent ${JSON.stringify(received(H))}`)
  await H.dismissOwnToasts(dev, "the toast saying the text was copied")
  await dev.page.mouse.click(link[0].x, link[0].y)
  await H.until(async () => ((await opened(dev)).length === 1 ? true : null), "a click on the link to open it")
  H.expect((await opened(dev))[0] === LINK, `a click on the link should open ${LINK}; it opened ${JSON.stringify(await opened(dev))}`)
  H.expect(received(H) === "", `a click on the link should send the program nothing; it has been sent ${JSON.stringify(received(H))}`)
  await H.dismissOwnToasts(dev, "the toast saying dux opened the link")

  // Shift with a drag: the press reaches the program at once, and the moves and
  // release follow, none carrying the Shift bit; nothing is selected.
  await H.sleep(300)
  forget(H)
  await standIn(dev)
  await dev.page.keyboard.down("Shift")
  await dev.page.mouse.move(hello[0].x, hello[0].y)
  await dev.page.mouse.down()
  const shiftPress = sgr(0, 0, 0, "M")
  await H.until(() => (received(H) === shiftPress ? true : null), `a press with Shift held to reach the program at once as ${shiftPress}; it has been sent ${JSON.stringify(received(H))}`)
  await dev.page.mouse.move(hello[1].x, hello[1].y, { steps: 12 })
  await dev.page.mouse.up()
  await dev.page.keyboard.up("Shift")
  const release = sgr(0, 0, 4, "m")
  await H.until(() => (received(H).endsWith(release) ? true : null), `the release of a drag with Shift held to reach the program as ${release}; it has been sent ${JSON.stringify(received(H))}`)
  const shifted = received(H)
  H.expect(shifted.includes("^[[<32;"), `the moves of a drag with Shift held should reach the program as move reports; it has been sent ${JSON.stringify(shifted)}`)
  H.expect(!/\^\[\[<(4|36);/.test(shifted), `nothing of a drag with Shift held should carry the Shift bit; it has been sent ${JSON.stringify(shifted)}`)
  await H.sleep(300) // waits for a copy that must NOT happen
  H.expect((await clipboard(dev)) === STAND_IN, "a drag with Shift held should select and copy nothing")
  ctx.log(`a drag with Shift held reached the program as ${shifted}`)

  // With no program tracking the mouse, xterm's own link handling would open a
  // link pressed and released on it however far the pointer went; a drag inside
  // it selects and opens nothing, and a click on it opens it.
  await stopProgram(H)
  await H.sleep(500)
  await H.dismissOwnToasts(dev, "the toast saying dux opened the link")
  const openedBefore = (await opened(dev)).length
  await standIn(dev)
  await dragAcross(dev, ...link)
  const untracked = await copied(H, dev, "a plain drag inside the link with no program tracking the mouse to copy what it selected")
  H.expect(untracked === "linktex", `with no program tracking the mouse, a plain drag inside the link should copy "linktex"; it copied ${JSON.stringify(untracked)}`)
  await H.sleep(500) // waits for an open that must NOT happen
  H.expect((await opened(dev)).length === openedBefore, `with no program tracking the mouse, a plain drag inside the link should open nothing; it opened ${JSON.stringify((await opened(dev)).slice(openedBefore))}`)
  await H.dismissOwnToasts(dev, "the toast saying the text was copied")
  await dev.page.mouse.click(link[0].x, link[0].y)
  await H.until(async () => ((await opened(dev)).length === openedBefore + 1 ? true : null), "with no program tracking the mouse, a click on the link to open it")

  // In the default encoding xterm keeps its selection when it reports; dux
  // clears it as soon as anything reaches the program, here the wheel.
  g = await openProgram(ctx, H, dev, hash, "default")
  await standIn(dev)
  await dragAcross(dev, at(g, 0, 0, 0.25), at(g, 0, 4, 0.75))
  const plain = await copied(H, dev, "a plain drag over \"hello\" in the default encoding to copy what it selected")
  H.expect(plain === "hello", `a plain drag over "hello" in the default encoding should copy "hello"; it copied ${JSON.stringify(plain)}`)
  await H.dismissOwnToasts(dev, "the toast saying the text was copied")
  // The selection is still there just before the wheel: the copy shortcut copies it.
  await standIn(dev)
  await copyShortcut(dev)
  const beforeWheel = await copied(H, dev, "the copy shortcut to copy the selection just before the wheel in the default encoding")
  H.expect(beforeWheel === "hello", `just before the wheel in the default encoding the copy shortcut should copy "hello"; it copied ${JSON.stringify(beforeWheel)}`)
  await H.dismissOwnToasts(dev, "the toast saying the text was copied")
  forget(H)
  await dev.page.mouse.wheel({ deltaY: 100 })
  await H.until(() => (received(H).includes("^[[M") ? true : null), `the wheel to reach the program as a default-encoding report; it has been sent ${JSON.stringify(received(H))}`)
  await standIn(dev)
  await copyShortcut(dev)
  await H.sleep(500) // waits for a copy that must NOT happen
  const afterWheel = await clipboard(dev)
  H.expect(afterWheel === STAND_IN, `the wheel reaching the program should have cleared the selection, so the copy shortcut copies nothing; it copied ${JSON.stringify(afterWheel)}`)

  // With the setting off a plain press reaches the program at once, and Shift
  // with a drag selects.
  await stopProgram(H)
  await H.lib.api("PATCH", "/api/v1/config/settings", { ui: { drag_selects_text: false } })
  g = await openProgram(ctx, H, dev, hash)
  const off = [at(g, 0, 0, 0.25), at(g, 0, 4, 0.75)]
  await dev.page.mouse.move(off[0].x, off[0].y)
  await dev.page.mouse.down()
  await H.until(() => (received(H) === sgr(0, 0, 0, "M") ? true : null), `with the setting off, a plain press to reach the program at once; it has been sent ${JSON.stringify(received(H))}`)
  await dev.page.mouse.up()
  await H.sleep(300)
  forget(H)
  await standIn(dev)
  await dev.page.keyboard.down("Shift")
  await dragAcross(dev, ...off)
  await dev.page.keyboard.up("Shift")
  const offCopied = await H.until(async () => {
    const text = await clipboard(dev)
    return text === STAND_IN ? null : text
  }, "with the setting off, a drag with Shift held to copy what it selected")
  H.expect(offCopied === "hello", `with the setting off, a drag with Shift held over "hello" should copy "hello"; it copied ${JSON.stringify(offCopied)}`)
  H.expect(received(H) === "", `with the setting off, a drag with Shift held should send the program nothing; it has been sent ${JSON.stringify(received(H))}`)
}

module.exports = {
  protects:
    "On a computer, over a program that has taken the mouse, a real plain drag selects and copies exactly the dragged text and sends the program nothing, a click reaches the program only on release at the pressed cell, though let go in the next cell, and clears the selection, double and triple clicks, the wheel and the middle button reach it, a drag with the middle button held reaches it whole with every move and release after its press, a drag inside a link after a right click on it opens nothing while a click on it opens it, Shift with a drag sends the program the whole drag from the press without the Shift bit, with no program tracking the mouse a drag inside a link selects and opens nothing while a click on it opens it, and in the default encoding the selection stays until the wheel reaches the program, which clears it; with ui.drag_selects_text off a plain press reaches the program at once and Shift with a drag selects.",
  run: scenario,
}
