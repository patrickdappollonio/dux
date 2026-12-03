// On a computer, an overflowing strip keeps its + level with its tab pills when
// the browser's scrollbar takes space: the scrollbar grows the box the tabs
// scroll in, and the + must not drop by half of it.
const { closeAddedTabsAfter, standaloneRow, stripWith } = require("../terminalRows.js")

// How far the scrollbar's thickness is made up for. The preview's browser hides
// its scrollbars, so the check gives the scroller a border of the thickness a
// classic scrollbar has, which grows its box and its offsetHeight minus
// clientHeight the same way.
const SCROLLBAR = 15

// The vertical centres of the strip's first pill and its + once the scrollbar
// has its room, and the scroller's overflow.
const levels = (page) =>
  page.evaluate((thickness) => {
    const list = [...document.querySelectorAll('[role="tablist"]')].find(
      (l) => l.getAttribute("aria-label") === "Terminals" && l.getBoundingClientRect().width > 0,
    )
    if (!list) return null
    const scroller = list.parentElement
    scroller.style.borderBottom = `${thickness}px solid transparent`
    const plus = [...list.closest("[data-toast-clear]").querySelectorAll("button")].find(
      (b) => b.getAttribute("aria-label") === "New terminal tab",
    )
    if (!plus) return null
    const centre = (el) => el.getBoundingClientRect().y + el.getBoundingClientRect().height / 2
    return {
      overflows: scroller.scrollWidth > scroller.clientWidth,
      pill: centre(list.querySelector('[role="tab"]')),
      plus: centre(plus),
    }
  }, SCROLLBAR)

module.exports = {
  protects:
    "On a computer, a strip whose tabs overflow keeps its + level with its tab pills when the scrollbar takes space under the tabs.",
  async run(ctx, H) {
    const { rowId, hash } = await standaloneRow(H)
    await closeAddedTabsAfter(ctx, H, rowId)
    const dev = await H.device(ctx, "computer")
    await H.goto(dev, hash)
    await H.drive(dev)
    await stripWith(H, dev.page, 1, "the row's strip to show its one tab")
    for (let tabs = 2; tabs <= 15; tabs++) {
      await H.press(dev, { name: "^New terminal tab$", selector: "button" })
      await stripWith(H, dev.page, tabs, `the strip to show ${tabs} tabs`)
    }
    // The border is measured after a frame, once the strip has laid out again.
    await levels(dev.page)
    await dev.page.evaluate(() => new Promise((done) => requestAnimationFrame(() => requestAnimationFrame(done))))
    const at = await levels(dev.page)
    H.expect(at !== null, "the terminal row's strip and its New terminal tab button should be on screen; they are not")
    H.expect(at.overflows, "fifteen tabs should be wider than the strip for this check to mean anything; they fit")
    H.expect(
      Math.abs(at.plus - at.pill) <= 1.5,
      `the + should sit level with the tab pills (centre ${at.pill}px) while the strip's scrollbar takes ${SCROLLBAR}px; its centre is at ${at.plus}px`,
    )
  },
}
