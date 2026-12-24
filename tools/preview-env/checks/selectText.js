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

module.exports = {
  OVERLAY,
  PANE_MENU,
  TERMINAL,
  TERMINAL_READY,
  enterSelectMode,
  highlightAgainstBlocks,
  openPaneMenu,
  phoneOnTerminal,
  ptySize,
  readBoxes,
  removeAfter,
  runInTerminal,
  shot,
  waitForOverlay,
}
