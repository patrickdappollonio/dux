// What the checks of the touch select-text mode share: a phone on the seeded
// standalone terminal, a program that prints a known screen, the mode's door and
// the questions asked of a screenshot. The terminal is WebGL, so its pixels are
// the only way to see what it draws; they are read in the page, where the
// browser decodes the picture, and only the answers cross the wire.
const { standaloneRow } = require("./terminalRows.js")

const paneState = (page) => require("./harness.js").paneState(page)

const OVERLAY = '[data-testid="select-text-overlay"]'
const TERMINAL = '[data-testid="terminal-container"]'

const TERMINAL_READY = () => document.querySelector('[data-testid="terminal-container"]') !== null

// The pane's own ⋯ on a phone terminal: the later of the two "Terminal actions"
// buttons, as `paneMenu` takes the last "Session actions" on an agent.
const PANE_MENU = { name: "^Terminal actions$", selector: "button", last: true }

// A phone on the seeded standalone terminal, driving it.
async function phoneOnTerminal(ctx, H, { scale = 1, ...options } = {}) {
  const { hash } = await standaloneRow(H)
  const dev = await H.device(ctx, "phone", { scale, ...options })
  await H.goto(dev, hash, { ready: TERMINAL_READY, what: "the terminal screen to load" })
  // A device that came before this one may still be let go of, so the pane can
  // show the take-over card for a moment; this phone takes it over then.
  const state = await H.until(async () => {
    const now = await paneState(dev.page)
    return now.card || now.terminal ? now : null
  }, "the terminal or its take-over card to show")
  if (state.card) await H.takeOver(dev)
  else await H.drive(dev)
  // The terminal measures its cells with the font it has when it fits, and refits
  // when the font loads, so the check starts once the fonts are in and the fit is done.
  await dev.page.evaluate(() => document.fonts.ready)
  await H.sleep(500)
  return dev
}

// Runs `script` in the terminal's shell, typed into the phone's message box and
// sent, and waits until the file `ready` exists in the container, which the
// script creates once it has printed what the check reads.
async function runInTerminal(H, dev, script, ready) {
  H.lib.containerSh(`rm -f ${ready}`)
  await H.press(dev, { name: null, selector: "textarea", last: true })
  await dev.page.keyboard.type(script)
  await H.press(dev, { name: "^Send$", selector: "button" })
  await H.until(
    () => H.lib.containerSh(`[ -e ${ready} ] && echo ready || true`).trim() || null,
    `the program typed into the terminal to create ${ready}`,
    { timeout: 15000 },
  )
}

// Puts away files a check made in the container, once it ends.
function removeAfter(ctx, H, ...files) {
  ctx.after(() => H.lib.containerSh(`rm -f ${files.join(" ")}`))
}

// The pane's menu on screen, as the names of its items; null when it did not open.
async function openPaneMenu(H, dev) {
  await H.press(dev, PANE_MENU)
  return H.until(
    () =>
      dev.page.evaluate(() => {
        const items = [...document.querySelectorAll("[role=menuitem]")]
          .filter((el) => el.getBoundingClientRect().width > 0)
          .map((el) => (el.textContent || "").replace(/\s+/g, " ").trim())
        return items.length ? items : null
      }),
    "the pane's menu to open",
  )
}

// Turns the mode on from the pane's menu and waits until the overlay holds the screen.
async function enterSelectMode(H, dev) {
  const items = await openPaneMenu(H, dev)
  H.expect(items.includes("Select text"), `the pane's menu should offer Select text on a phone; it offers ${items.join(", ")}`)
  await H.press(dev, { name: "^Select text$", selector: "[role=menuitem]" })
  await waitForOverlay(H, dev)
  // The menu fades out over its own backdrop, which takes a press meant for the
  // screen underneath until it is gone.
  await H.waitFor(dev.page, () => document.querySelector('[role="menu"]') === null, "the pane's menu to close after Select text")
}

async function waitForOverlay(H, dev) {
  await H.waitFor(
    dev.page,
    (selector) => document.querySelector(`${selector} [data-row]`) !== null,
    "the select-text overlay to be laid over the terminal",
    { arg: OVERLAY },
  )
  await H.frames(dev.page)
}

// The shell's own answer to how big its terminal is, written by a script that
// ran `stty size > file`: the rows and columns the program was told.
function ptySize(H, file) {
  const [rows, cols] = H.lib.containerSh(`cat ${file}`).trim().split(/\s+/).map(Number)
  H.expect(rows > 0 && cols > 0, `the terminal's size, written by stty, should be two numbers; it read "${H.lib.containerSh(`cat ${file}`).trim()}"`)
  return { rows, cols }
}

// The size of the terminal named in `ttyFile`, which a script wrote with `tty`,
// asked of that terminal itself once it has as many rows as the overlay lays
// out. A terminal grown back after the page's layout changed (the message box
// shrinking once its text is sent) tells its program the new size later, and
// later still on a busy machine.
async function ptySizeAsLaidOut(H, dev, ttyFile, { timeout = 10000 } = {}) {
  const tty = H.lib.containerSh(`cat ${ttyFile}`).trim()
  H.expect(tty.startsWith("/dev/"), `the script should have written its terminal's device to ${ttyFile}; it holds "${tty}"`)
  const laidOut = () => dev.page.evaluate((overlay) => document.querySelector(overlay)?.querySelectorAll("[data-row]").length ?? 0, OVERLAY)
  let last = null
  const deadline = Date.now() + timeout
  for (;;) {
    const [rows, cols] = H.lib.containerSh(`stty -F ${tty} size`).trim().split(/\s+/).map(Number)
    last = { rows, cols, overlay: await laidOut() }
    if (rows > 0 && cols > 0 && rows === last.overlay) return { rows, cols }
    if (Date.now() > deadline) break
    await H.sleep(100)
  }
  H.expect(false, `the terminal should tell its program as many rows as the overlay lays out within ${timeout / 1000}s; it says ${last.rows}x${last.cols} and the overlay lays out ${last.overlay} rows`)
}

// The visible terminal's screen element and the overlay, as rectangles in CSS
// pixels, with the screen's size so that nothing here reads xterm's own fields.
function readBoxes(page) {
  return page.evaluate(
    (selectors) => {
      const screen = [...document.querySelectorAll(`${selectors.terminal} .xterm-screen`)].find((s) => s.getBoundingClientRect().width > 0)
      const overlay = document.querySelector(selectors.overlay)
      if (!screen || !overlay) return null
      const s = screen.getBoundingClientRect()
      return { left: s.left, top: s.top, width: s.width, height: s.height, dpr: window.devicePixelRatio, innerWidth: window.innerWidth }
    },
    { terminal: TERMINAL, overlay: OVERLAY },
  )
}

// A picture of the page at device resolution, as base64.
async function shot(page) {
  return Buffer.from(await page.screenshot({ type: "png", encoding: "base64" }), "base64").toString("base64")
}

// Decodes two pictures taken at device resolution and says where, within `band`
// (device pixels), the first one has bright columns (the drawn blocks, as runs of
// columns) and where the second differs from the first (the highlight). The
// difference is searched across the band's full height, and its vertical extent
// is read down the column `probeX`, which the caller chooses to be a blank cell
// inside the highlight so the first picture is plain background there.
async function highlightAgainstBlocks(page, plain, selected, band, probeX, blockX) {
  return page.evaluate(
    async (plainB64, selectedB64, b, probe, block) => {
      const decode = async (b64) => {
        const bytes = Uint8Array.from(atob(b64), (c) => c.charCodeAt(0))
        const bitmap = await createImageBitmap(new Blob([bytes], { type: "image/png" }))
        const canvas = new OffscreenCanvas(bitmap.width, bitmap.height)
        const g = canvas.getContext("2d", { willReadFrequently: true })
        g.drawImage(bitmap, 0, 0)
        return { data: g.getImageData(0, 0, bitmap.width, bitmap.height).data, width: bitmap.width, height: bitmap.height }
      }
      const a = await decode(plainB64)
      const s = await decode(selectedB64)
      const px = (img, x, y) => {
        const i = (y * img.width + x) * 4
        return [img.data[i], img.data[i + 1], img.data[i + 2]]
      }
      const luminance = ([r, g, bl]) => 0.2126 * r + 0.7152 * g + 0.0722 * bl
      const inner = { top: b.top + 3, bottom: b.bottom - 3 }
      const blocks = []
      let open = null
      for (let x = b.left; x < b.right; x++) {
        let sum = 0
        for (let y = inner.top; y < inner.bottom; y++) sum += luminance(px(a, x, y))
        const bright = sum / (inner.bottom - inner.top) > 128
        if (bright && open === null) open = x
        if (!bright && open !== null) {
          blocks.push([open, x])
          open = null
        }
      }
      if (open !== null) blocks.push([open, b.right])
      let left = null
      let right = null
      for (let x = b.left; x < b.right; x++) {
        let changed = false
        for (let y = inner.top; y < inner.bottom && !changed; y++) {
          const p = px(a, x, y)
          const q = px(s, x, y)
          changed = Math.abs(p[0] - q[0]) > 6 || Math.abs(p[1] - q[1]) > 6 || Math.abs(p[2] - q[2]) > 6
        }
        if (changed) {
          if (left === null) left = x
          right = x + 1
        }
      }
      const column = (x, test) => {
        let top = null
        let bottom = null
        for (let y = b.top - 6; y < b.bottom + 6; y++) {
          if (test(px(a, x, y), px(s, x, y))) {
            if (top === null) top = y
            bottom = y + 1
          }
        }
        return top === null ? null : [top, bottom]
      }
      const mid = Math.round((b.top + b.bottom) / 2)
      const across = (img) => Array.from({ length: b.right - b.left }, (_, i) => luminance(px(img, b.left + i, mid)))
      return {
        bandLeft: b.left,
        plainAcross: across(a),
        selectedAcross: across(s),
        width: a.width,
        blocks,
        highlight: left === null ? null : [left, right],
        blockRows: column(block, (p) => luminance(p) > 128),
        highlightRows: column(probe, (p, q) => Math.abs(p[0] - q[0]) > 6 || Math.abs(p[1] - q[1]) > 6 || Math.abs(p[2] - q[2]) > 6),
      }
    },
    plain,
    selected,
    band,
    probeX,
    blockX,
  )
}

// Decodes two pictures taken at device resolution and says, for each row band
// (device pixels, with `end` where the selection's highlight should stop), how
// much highlight lies past `end` and how much the highlight adds over plain
// background before it. Highlight is what the second picture adds to the first,
// so a pixel of a letter that the selection leaves alone counts for nothing.
// Past `end` it is added up as coverage, a pixel it half covers counting half,
// against what one highlight adds over plain background: `full`, or when it is
// null what the second picture adds at `probe`, a point of plain background
// inside one item's highlight. Over plain background a pixel that two highlight
// boxes cover gains more than that. A band marked `edges` also says where its
// highlight starts and stops: the first and the last column, from 12 pixels
// before `left`, where it covers half of a pixel or more.
async function highlightOutside(page, plain, selected, bands, full, probe = null) {
  return page.evaluate(
    async (plainB64, selectedB64, rows, known, at) => {
      const decode = async (b64) => {
        const bytes = Uint8Array.from(atob(b64), (c) => c.charCodeAt(0))
        const bitmap = await createImageBitmap(new Blob([bytes], { type: "image/png" }))
        const canvas = new OffscreenCanvas(bitmap.width, bitmap.height)
        const g = canvas.getContext("2d", { willReadFrequently: true })
        g.drawImage(bitmap, 0, 0)
        return { data: g.getImageData(0, 0, bitmap.width, bitmap.height).data, width: bitmap.width }
      }
      const a = await decode(plainB64)
      const s = await decode(selectedB64)
      const lum = (img, x, y) => {
        const i = (y * img.width + x) * 4
        return 0.2126 * img.data[i] + 0.7152 * img.data[i + 1] + 0.0722 * img.data[i + 2]
      }
      const added = (x, y) => lum(s, x, y) - lum(a, x, y)
      const one = known ?? added(at.x, at.y)
      // The most of one highlight that covers a pixel of plain background in column `x`.
      const coverage = (x, inner) => {
        let most = 0
        for (let y = inner.top; y < inner.bottom; y++) {
          if (lum(a, x, y) < 10) most = Math.max(most, Math.min(1, Math.max(0, added(x, y)) / one))
        }
        return most
      }
      const report = rows.map((b) => {
        const inner = { top: b.top + 3, bottom: b.bottom - 3 }
        let past = 0
        let pastAt = null
        for (let x = b.end; x < b.right; x++) {
          const most = coverage(x, inner)
          if (most > 0.05 && pastAt === null) pastAt = x
          past += most
        }
        let brightest = 0
        let brightestAt = null
        for (let x = b.left; x < b.end; x++) {
          for (let y = inner.top; y < inner.bottom; y++) {
            if (lum(a, x, y) >= 10) continue
            const v = added(x, y)
            if (v > brightest) {
              brightest = v
              brightestAt = x
            }
          }
        }
        let first = null
        let last = null
        if (b.edges) {
          for (let x = Math.max(0, b.left - 12); x < b.right; x++) {
            if (coverage(x, inner) < 0.5) continue
            if (first === null) first = x
            last = x + 1
          }
        }
        return { past, pastAt, brightest, brightestAt, first, last }
      })
      return { one, rows: report }
    },
    plain,
    selected,
    bands,
    full,
    probe,
  )
}

module.exports = {
  OVERLAY,
  PANE_MENU,
  TERMINAL,
  TERMINAL_READY,
  enterSelectMode,
  highlightAgainstBlocks,
  highlightOutside,
  openPaneMenu,
  phoneOnTerminal,
  ptySize,
  ptySizeAsLaidOut,
  readBoxes,
  removeAfter,
  runInTerminal,
  shot,
  waitForOverlay,
}
