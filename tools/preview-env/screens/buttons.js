// Photographs the button family's sample page that buttons.sh serves from Vite
// inside the preview container: the whole page at a computer's width and at a
// phone's, with the hover, focus and pressed columns forced through the DevTools
// protocol (a page cannot hover itself), and then each menu the open column
// holds, opened by a click, one picture each.
//
//   CHROME=<path-to-chrome> node buttons.js <page url> <output directory>
//
// It needs puppeteer-core in tools/preview-env and the page served; buttons.sh
// does both. It clears only its own output folder, ../shots/buttons, and checks
// every picture, blank or menu-less, before writing it.
const fs = require("fs")
const path = require("path")
const puppeteer = require("puppeteer-core")

const [url, outDir] = process.argv.slice(2)
if (!url || !outDir) {
  console.error("usage: CHROME=<path-to-chrome> node buttons.js <page url> <output directory>")
  process.exit(2)
}
const ownOut = path.resolve(__dirname, "..", "shots", "buttons")
const requestedOut = path.resolve(outDir)
if (requestedOut !== ownOut) {
  console.error(`refusing to clear ${requestedOut}: this script only clears its own output folder ${ownOut}`)
  process.exit(2)
}
fs.rmSync(requestedOut, { recursive: true, force: true })
fs.mkdirSync(requestedOut, { recursive: true })

// As shot.js: the scale is a browser flag, never puppeteer's deviceScaleFactor.
// The pointer flags are lib.js's FINE_POINTER: Tailwind's hover: asks the browser
// whether it can hover, and headless Chromium otherwise says it cannot.
const LAUNCH = [
  "--no-sandbox",
  "--disable-dev-shm-usage",
  "--force-color-profile=srgb",
  "--hide-scrollbars",
  "--force-device-scale-factor=2",
  "--window-size=1440,900",
  "--blink-settings=primaryHoverType=2,availableHoverTypes=2,primaryPointerType=4,availablePointerTypes=4",
]

// A press is a hover held down, so pressed forces both.
const FORCED = {
  hover: ["hover"],
  focus: ["focus", "focus-visible"],
  pressed: ["hover", "active"],
}

// The focus column belongs to the arrow half of a split button; every other
// state belongs to the control that stands for it, a link anchor or a button.
// An icon group's halves carry their tooltip's slot, so its first half is
// found as the first button in its group.
const FIRST_CONTROL = '[data-slot="button"]:first-of-type, [data-icon-group] button:first-of-type'
const TARGETS = {
  hover: [{ cells: 'td[data-state="hover"]', within: FIRST_CONTROL }],
  focus: [
    { cells: '[data-purpose] td[data-state="focus"]', within: '[data-slot="button"]:first-of-type' },
    { cells: '[data-split] td[data-state="focus"]', within: 'button[aria-haspopup="menu"]' },
    { cells: '[data-icon-group] td[data-state="focus"]', within: '[data-icon-group] button:first-of-type' },
  ],
  pressed: [{ cells: 'td[data-state="pressed"]', within: FIRST_CONTROL }],
}

const PAD = 8
const sleep = (ms) => new Promise((r) => setTimeout(r, ms))

async function open(browser, { width, height, mobile }) {
  const page = await browser.newPage()
  const cdp = await page.createCDPSession()
  await cdp.send("Emulation.setDeviceMetricsOverride", { width, height, deviceScaleFactor: 0, mobile })
  await page.goto(url, { waitUntil: "networkidle0", timeout: 60000 })
  await page.waitForSelector("[data-purpose]", { timeout: 30000 })
  await sleep(300)
  return { page, cdp }
}

// Forced states hold for as long as the protocol session lives. Every cell that
// should show a state must hold a control for that state, or the picture lies.
async function forceStates(page, cdp) {
  await cdp.send("DOM.enable")
  await cdp.send("CSS.enable")
  const { root } = await cdp.send("DOM.getDocument", { depth: -1 })
  for (const [state, groups] of Object.entries(TARGETS)) {
    let forced = 0
    for (const { cells, within } of groups) {
      const { nodeIds: cellIds } = await cdp.send("DOM.querySelectorAll", { nodeId: root.nodeId, selector: cells })
      const labels = await page.evaluate(
        (selector) =>
          [...document.querySelectorAll(selector)].map((cell) => {
            const purpose = cell.closest("[data-purpose]")?.getAttribute("data-purpose")
            const split = cell.closest("[data-split]")?.getAttribute("data-split")
            const what = cell.closest("[data-icon-group]") ? "icon group" : `split ${split}`
            const size = cell.closest("tr")?.getAttribute("data-size")
            return `${purpose ?? what} ${size} ${cell.getAttribute("data-state")}`
          }),
        cells,
      )
      if (labels.length !== cellIds.length) throw new Error(`could not name every ${state} cell`)
      for (let i = 0; i < cellIds.length; i++) {
        const { nodeIds } = await cdp.send("DOM.querySelectorAll", { nodeId: cellIds[i], selector: within })
        if (nodeIds.length === 0) throw new Error(`the ${state} cell ${labels[i]} has no control to force`)
        for (const nodeId of nodeIds) {
          await cdp.send("CSS.forcePseudoState", { nodeId, forcedPseudoClasses: FORCED[state] })
          forced++
        }
      }
    }
    if (forced === 0) throw new Error(`the page has no ${state} column`)
  }
}

async function wholePage(browser, name, viewport) {
  const { page, cdp } = await open(browser, viewport)
  await forceStates(page, cdp)
  if (!viewport.mobile) {
    const cursor = await page.evaluate(() => {
      const link = document.querySelector('[data-purpose="link"] [data-state="disabled"] a')
      return link === null ? null : getComputedStyle(link).cursor
    })
    if (cursor !== "not-allowed") throw new Error(`the disabled link shows the ${cursor} pointer, not not-allowed`)
    // What a pointer resting on each control's middle would show, a hand only
    // on one that can be pressed: a disabled or loading control passes the
    // pointer through, so the cursor is read off whatever the point lands on.
    // Every control counts, a menu trigger's included, whatever it names its slot.
    const wrapped = await page.$$eval("[data-wrapped] td[data-state] button", (els) => els.length)
    if (wrapped !== 3) throw new Error(`the page should hold three buttons rendered by a menu trigger; it holds ${wrapped}`)
    const wrong = await page.evaluate(() => {
      const out = []
      for (const control of document.querySelectorAll("td[data-state] :is(button, a)")) {
        const state = control.closest("td").getAttribute("data-state")
        if (!["rest", "disabled", "loading"].includes(state)) continue
        control.scrollIntoView({ block: "center", inline: "center" })
        const box = control.getBoundingClientRect()
        const hit = document.elementFromPoint(box.left + box.width / 2, box.top + box.height / 2)
        const cursor = hit === null ? "none" : getComputedStyle(hit).cursor
        const hand = cursor === "pointer"
        const unavailable = control.matches(':disabled, [aria-disabled="true"]')
        if (hand === unavailable) {
          const where = control.closest("[data-purpose], [data-split], [data-icon-group], [data-no-icon-loading], [data-wrapped]")
          const row = control.closest("tr")
          out.push(`${where?.getAttribute("data-purpose") ?? where?.getAttribute("data-split") ?? where?.id ?? "?"} ${row?.getAttribute("data-size") ?? row?.getAttribute("data-purpose-row") ?? ""} ${state}: ${cursor}`)
        }
      }
      window.scrollTo(0, 0)
      return out
    })
    if (wrong.length > 0) throw new Error(`these controls show the wrong pointer:\n${wrong.join("\n")}`)
  } else {
    // A button whose words fold away on a phone shows its icon in its middle,
    // at every size: each sample's icon centre against its button's.
    const folded = await page.evaluate(() =>
      [...document.querySelectorAll("[data-fold]")].map((cell) => {
        const button = cell.querySelector("button")
        const icon = button?.querySelector("svg")
        if (!button || !icon) return { size: cell.getAttribute("data-fold"), missing: true }
        const b = button.getBoundingClientRect()
        const i = icon.getBoundingClientRect()
        return {
          size: cell.getAttribute("data-fold"),
          dx: i.left + i.width / 2 - (b.left + b.width / 2),
          dy: i.top + i.height / 2 - (b.top + b.height / 2),
          width: b.width,
        }
      }),
    )
    if (folded.length !== 5) throw new Error(`the page should hold a folding button at each of five sizes; it holds ${folded.length}`)
    const off = folded.filter((f) => f.missing || Math.abs(f.dx) > 0.5 || Math.abs(f.dy) > 0.5)
    if (off.length > 0) {
      throw new Error(
        `on a phone these folded buttons do not show their icon in their middle:\n${off
          .map((f) => (f.missing ? `${f.size}: no button or icon` : `${f.size}: ${f.dx.toFixed(1)}px across, ${f.dy.toFixed(1)}px down, ${f.width}px wide`))
          .join("\n")}`,
      )
    }
    console.log(`folded icons centred: ${folded.map((f) => `${f.size} ${f.dx.toFixed(2)}/${f.dy.toFixed(2)}`).join(", ")}`)
  }
  await sleep(300)
  const size = await page.evaluate(() => ({
    width: document.documentElement.scrollWidth,
    height: document.documentElement.scrollHeight,
  }))
  const file = path.join(outDir, `${name}.png`)
  const buffer = await page.screenshot({ fullPage: true })
  const clip = { x: 0, y: 0, width: size.width, height: size.height }
  const seen = await inspect(page, buffer, clip, { left: 0, top: 0, right: size.width, bottom: size.height })
  if (seen.nonBackground < 500) throw new Error(`the picture ${file} is blank`)
  fs.writeFileSync(file, buffer)
  console.log("wrote", file)
  await page.close()
}

// Where the menu and the control that opened it sit on the whole page, not in
// the window: a screenshot's clip starts at the page's top left.
function framed(page, cell) {
  return page.evaluate(
    ({ id, pad }) => {
      const cellEl = document.querySelector(`[data-open-cell="${id}"]`)
      const menu = document.querySelector('[role="menu"]')
      const trigger = cellEl?.querySelector('button[aria-haspopup="menu"]')
      if (!cellEl || !menu || !trigger) return null
      const at = (el) => {
        const r = el.getBoundingClientRect()
        return { left: r.left + window.scrollX, top: r.top + window.scrollY, right: r.right + window.scrollX, bottom: r.bottom + window.scrollY }
      }
      const subject = at(trigger.closest('[role="group"]') ?? trigger)
      const openMenu = at(menu)
      const pageWidth = document.documentElement.scrollWidth
      const pageHeight = document.documentElement.scrollHeight
      const left = Math.max(0, Math.min(subject.left, openMenu.left) - pad)
      const top = Math.max(0, Math.min(subject.top, openMenu.top) - pad)
      const right = Math.min(pageWidth, Math.max(subject.right, openMenu.right) + pad)
      const bottom = Math.min(pageHeight, Math.max(subject.bottom, openMenu.bottom) + pad)
      const holdsMenu =
        openMenu.left >= left && openMenu.right <= right && openMenu.top >= top && openMenu.bottom <= bottom
      const opensBelow = openMenu.top >= subject.bottom
      return {
        clip: { x: left, y: top, width: right - left, height: bottom - top },
        menu: openMenu,
        holdsMenu,
        opensBelow,
      }
    },
    { id: cell, pad: PAD },
  )
}

// Reads the picture back in the browser: the page's background is its top-left
// pixel, and the menu's own area must show pixels unlike it.
async function inspect(page, buffer, clip, menu) {
  return page.evaluate(
    async ({ data, clip, menu }) => {
      const image = new Image()
      image.src = `data:image/png;base64,${data}`
      await image.decode()
      const canvas = document.createElement("canvas")
      canvas.width = image.width
      canvas.height = image.height
      const context = canvas.getContext("2d")
      context.drawImage(image, 0, 0)
      const pixels = context.getImageData(0, 0, image.width, image.height).data
      const background = [pixels[0], pixels[1], pixels[2]]
      const differs = (i) =>
        Math.abs(pixels[i] - background[0]) +
          Math.abs(pixels[i + 1] - background[1]) +
          Math.abs(pixels[i + 2] - background[2]) >
        18
      let nonBackground = 0
      for (let i = 0; i < pixels.length; i += 4) if (differs(i)) nonBackground++
      const scale = image.width / clip.width
      const left = Math.max(0, Math.round((menu.left - clip.x) * scale))
      const top = Math.max(0, Math.round((menu.top - clip.y) * scale))
      const right = Math.min(image.width, Math.round((menu.right - clip.x) * scale))
      const bottom = Math.min(image.height, Math.round((menu.bottom - clip.y) * scale))
      let menuPixels = 0
      let menuNonBackground = 0
      for (let y = top; y < bottom; y++) {
        for (let x = left; x < right; x++) {
          menuPixels++
          if (differs((y * image.width + x) * 4)) menuNonBackground++
        }
      }
      return { nonBackground, menuPixels, menuNonBackground }
    },
    { data: Buffer.from(buffer).toString("base64"), clip, menu },
  )
}

async function openMenus(browser) {
  const { page } = await open(browser, { width: 1440, height: 900, mobile: false })
  const cells = await page.$$eval("[data-open-cell]", (els) => els.map((el) => el.getAttribute("data-open-cell")))
  if (cells.length === 0) throw new Error("the page has no open column")
  for (const cell of cells) {
    const trigger = await page.$(`[data-open-cell="${cell}"] button[aria-haspopup="menu"]`)
    if (!trigger) throw new Error(`the open cell ${cell} has no menu trigger`)
    await trigger.evaluate((el) => el.scrollIntoView({ block: "center" }))
    await trigger.click()
    await page.waitForSelector('[role="menu"]', { visible: true, timeout: 5000 })
    await sleep(400)
    const frame = await framed(page, cell)
    if (frame === null) throw new Error(`the open cell ${cell} lost its button or menu`)
    if (!frame.holdsMenu) throw new Error(`the open cell ${cell} would be framed without its menu`)
    if (!frame.opensBelow) throw new Error(`the menu for ${cell} opened upward`)
    const file = path.join(outDir, `open-${cell}.png`)
    fs.rmSync(file, { force: true })
    const buffer = await page.screenshot({ clip: frame.clip })
    const seen = await inspect(page, buffer, frame.clip, frame.menu)
    if (seen.nonBackground < 500) throw new Error(`the picture ${file} is blank`)
    if (seen.menuNonBackground < 200 || seen.menuNonBackground < seen.menuPixels * 0.2) {
      throw new Error(`the picture ${file} does not show its menu`)
    }
    fs.writeFileSync(file, buffer)
    console.log("wrote", file)
    await page.keyboard.press("Escape")
    await page.waitForSelector('[role="menu"]', { hidden: true, timeout: 5000 })
    await sleep(200)
  }
  await page.close()
}

;(async () => {
  const browser = await puppeteer.launch({
    executablePath: process.env.CHROME,
    headless: "new",
    defaultViewport: null,
    args: LAUNCH,
  })
  try {
    await wholePage(browser, "buttons-computer", { width: 1440, height: 900, mobile: false })
    await wholePage(browser, "buttons-phone", { width: 390, height: 844, mobile: true })
    await openMenus(browser)
  } finally {
    await browser.close()
  }
})().catch((e) => {
  console.error(String(e))
  process.exit(1)
})
