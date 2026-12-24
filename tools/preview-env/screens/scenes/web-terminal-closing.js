// A standalone terminal row with two tabs whose second tab was closed while its
// shell ignores the close: its pill stays in the strip reading Closing, and
// picking it shows its card, with Force stop…, where the terminal screen was.
const { DESKTOP, clearToasts, closingRowTab, expectVisible, expectVisibleText, sleep } = require("../lib.js")

module.exports = {
  file: "web-terminal-closing.png",
  viewport: "desktop",
  async shoot(page, { after }) {
    await closingRowTab(page, after)
    await page.click("[data-closing-pill]")
    await sleep(1200)
    await page.mouse.move(4, 4)
    await clearToasts(page)
    await expectVisible(page, '[data-testid="terminal-row-strip"] [data-closing-pill]', "the closing tab's pill")
    await expectVisibleText(page, "Closing", {
      selector: "[data-closing-pill] *",
      what: "the Closing word on the closed tab's pill",
    })
    await expectVisibleText(page, "Force stop…", { selector: "button", what: "the card's Force stop… button" })
    return { x: 0, y: 0, ...DESKTOP }
  },
}
