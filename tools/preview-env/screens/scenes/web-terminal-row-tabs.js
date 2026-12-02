// A standalone terminal row with three tabs: the strip above the terminal with
// one pill per tab and the + at its end, and the list keeping one row for them
// that says how many tabs it has.
const {
  clearToasts,
  expectNoCover,
  expectPanePainted,
  expectVisible,
  expectVisibleText,
  growTerminalRow,
  goto,
  sleep,
  takeOver,
} = require("../lib.js")

module.exports = {
  file: "web-terminal-row-tabs.png",
  viewport: "desktop",
  async shoot(page, { after }) {
    const row = await growTerminalRow("standalone", 3)
    after(row.undo)
    await goto(page, row.hash)
    await takeOver(page)
    await sleep(2000)
    // A bare prompt is too little ink for the pane's guard, and a listing says
    // the tab is a live shell. It goes into the row's last tab, which the undo
    // closes, so the seeded first tab's scrollback stays as it was.
    await page.evaluate(() => {
      const pills = [...document.querySelectorAll('[data-testid="terminal-row-strip"] [role="tab"]')]
      pills.at(-1).click()
    })
    await sleep(1500)
    await page.mouse.click(900, 500)
    await page.keyboard.type("ls /etc | head -12", { delay: 30 })
    await page.keyboard.press("Enter")
    await sleep(1500)
    await clearToasts(page)
    await expectNoCover(page)
    await expectPanePainted(page)
    await expectVisible(page, '[data-testid="terminal-row-strip"]', "the row's tab strip")
    await expectVisible(page, '[aria-label="New terminal tab"]', "the strip's + button")
    await expectVisibleText(page, "3 tabs", { what: "the list row's tab count" })
    return { x: 0, y: 0, width: 1440, height: 900 }
  },
}
