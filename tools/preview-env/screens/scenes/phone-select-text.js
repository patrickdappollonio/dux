// A phone with the select-text mode on: some of the terminal's text selected on
// the invisible text laid over it, and the flap showing Copy and Done beside the
// terminals switch and the pane's menu.
const {
  PHONE,
  clearToasts,
  expectNoCover,
  expectPanePainted,
  expectVisible,
  expectVisibleText,
  openPhoneAgent,
  refusal,
  sleep,
} = require("../lib.js")

const OVERLAY = '[data-testid="select-text-overlay"]'

// The centre of the first visible control whose accessible name or text matches.
const where = (page, selector, name) =>
  page.evaluate(
    (sel, source) => {
      const re = new RegExp(source)
      const el = [...document.querySelectorAll(sel)]
        .filter((e) => e.getBoundingClientRect().width > 0)
        .filter((e) => re.test(e.getAttribute("aria-label") || e.textContent || ""))
        .at(-1)
      if (!el) return null
      const r = el.getBoundingClientRect()
      return { x: r.x + r.width / 2, y: r.y + r.height / 2 }
    },
    selector,
    name,
  )

async function tap(page, selector, name) {
  let at = null
  for (let i = 0; i < 20 && !at; i++) {
    at = await where(page, selector, name)
    if (!at) await sleep(250)
  }
  if (!at) throw refusal(`there is nothing to tap named ${name}`)
  await page.touchscreen.tap(at.x, at.y)
  await sleep(500)
}

module.exports = {
  file: "phone-select-text.png",
  viewport: "phone",
  async shoot(page, { after }) {
    await openPhoneAgent(page, after)
    await tap(page, "button", "^Session actions$")
    await tap(page, "[role=menuitem]", "^Select text$")
    await page.waitForSelector(`${OVERLAY} [data-row]`, { timeout: 10000 })
    // The notice that output is paused is a toast, which is never in a picture.
    await clearToasts(page)
    await sleep(1000)
    // The agent's retry lines, from the start of one to the end of the next.
    const selected = await page.evaluate((overlay) => {
      const rows = [...document.querySelector(overlay).querySelectorAll("[data-row]")]
      const text = (r) => r.textContent || ""
      const from = rows.findIndex((r) => /Added the retry policy/.test(text(r)))
      const to = rows.findIndex((r) => /Running focused tests/.test(text(r)))
      if (from < 0 || to < from) return null
      const first = rows[from].firstElementChild.firstChild
      const last = rows[to].lastElementChild.firstChild
      window.getSelection().setBaseAndExtent(first, 0, last, last.length)
      return window.getSelection().toString()
    }, OVERLAY)
    if (!selected) throw refusal("the agent's lines about the retry policy are not on the screen, so there is nothing to select")
    await sleep(500)
    await expectNoCover(page)
    await expectPanePainted(page)
    await expectVisible(page, '[data-testid="pane-select-copy"]', "the Copy button")
    await expectVisible(page, '[data-testid="pane-select-done"]', "the Done button")
    await expectVisibleText(page, "retry policy", { selector: OVERLAY, what: "the text of the screen, laid over the terminal" })
    return { x: 0, y: 0, ...PHONE }
  },
}
