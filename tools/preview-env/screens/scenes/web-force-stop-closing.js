// The force-stop confirmation for a terminal tab already closing, opened from
// its card's Force stop…: Cancel has the focus and the confirm is destructive.
const { boxOf, clearToasts, clickText, closingRowTab, expectDialogOpen, expectVisibleText, sleep } = require("../lib.js")

module.exports = {
  file: "web-force-stop-closing.png",
  viewport: "desktop",
  async shoot(page, { after }) {
    await closingRowTab(page, after)
    await page.click("[data-closing-pill]")
    await sleep(1200)
    await clickText(page, "^Force stop…$", "button")
    await sleep(1200)
    await page.mouse.move(4, 4)
    await clearToasts(page)
    await expectDialogOpen(page, "Force-stop")
    await expectVisibleText(page, "Cancel", { selector: '[role="dialog"] button' })
    return await boxOf(page, ['[role="dialog"]'], 12)
  },
}
