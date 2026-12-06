// Photographs the button family's sample page that buttons.sh serves: the whole
// page at a computer's width and at a phone's, with the hover, focus and pressed
// columns forced through the DevTools protocol (a page cannot hover itself), and
// then each menu the open column holds, opened by a click, one picture each.
const path = require("path")
const puppeteer = require("puppeteer-core")

const [url, outDir] = process.argv.slice(2)
if (!url || !outDir) {
  console.error("usage: node buttons.js <page url> <output directory>")
  process.exit(2)
}

// As shot.js: the scale is a browser flag, never puppeteer's deviceScaleFactor.
const LAUNCH = [
  "--no-sandbox",
  "--disable-dev-shm-usage",
  "--force-color-profile=srgb",
  "--hide-scrollbars",
  "--force-device-scale-factor=2",
  "--window-size=1440,900",
]

// A press is a hover held down, so pressed forces both.
const FORCED = {
  hover: ["hover"],
  focus: ["focus", "focus-visible"],
  pressed: ["hover", "active"],
}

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

// Forced states hold for as long as the protocol session lives.
async function forceStates(cdp) {
  await cdp.send("DOM.enable")
  await cdp.send("CSS.enable")
  const { root } = await cdp.send("DOM.getDocument", { depth: -1 })
  for (const [state, classes] of Object.entries(FORCED)) {
    // The first button of a cell: the button itself, or a split button's main half.
    const { nodeIds } = await cdp.send("DOM.querySelectorAll", {
      nodeId: root.nodeId,
      selector: `td[data-state="${state}"] button:first-of-type`,
    })
    if (nodeIds.length === 0) throw new Error(`the page has no ${state} column`)
    for (const nodeId of nodeIds) {
      await cdp.send("CSS.forcePseudoState", { nodeId, forcedPseudoClasses: classes })
    }
  }
}

async function wholePage(browser, name, viewport) {
  const { page, cdp } = await open(browser, viewport)
  await forceStates(cdp)
  await sleep(300)
  const file = path.join(outDir, `${name}.png`)
  await page.screenshot({ path: file, fullPage: true })
  console.log("wrote", file)
  await page.close()
}

async function openMenus(browser) {
  const { page } = await open(browser, { width: 1440, height: 900, mobile: false })
  const cells = await page.$$eval("[data-open-cell]", (els) => els.map((el) => el.getAttribute("data-open-cell")))
  if (cells.length === 0) throw new Error("the page has no open column")
  for (const cell of cells) {
    const trigger = await page.$(`[data-open-cell="${cell}"] button[aria-haspopup="menu"]`)
    if (!trigger) throw new Error(`the open cell ${cell} has no menu trigger`)
    await trigger.scrollIntoView()
    await trigger.click()
    await page.waitForSelector('[role="menu"]', { visible: true, timeout: 5000 })
    await sleep(400)
    const box = await page.evaluate((id) => {
      const rects = [document.querySelector(`[data-open-cell="${id}"]`), document.querySelector('[role="menu"]')].map(
        (el) => el.getBoundingClientRect(),
      )
      const left = Math.min(...rects.map((r) => r.left)) - 16
      const top = Math.min(...rects.map((r) => r.top)) - 16
      const right = Math.max(...rects.map((r) => r.right)) + 16
      const bottom = Math.max(...rects.map((r) => r.bottom)) + 16
      return { x: Math.max(0, left), y: Math.max(0, top), width: right - Math.max(0, left), height: bottom - Math.max(0, top) }
    }, cell)
    const file = path.join(outDir, `open-${cell}.png`)
    await page.screenshot({ path: file, clip: box })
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
