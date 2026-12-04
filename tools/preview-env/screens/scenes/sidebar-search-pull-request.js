// The sidebar search finding an agent through one of its pull requests: the row
// says what matched on a line of its own, with the matched characters lit.
const { agents, clearToasts, expectRows, expectVisibleText, goto, sleep } = require("../lib.js")

module.exports = {
  file: "sidebar-search-pull-request.png",
  viewport: "desktop",
  async shoot(page) {
    await agents()
    await goto(page, "")
    const field = 'input[aria-label="Search agents and terminals"]'
    await page.waitForSelector(field, { timeout: 10000 })
    await page.focus(field)
    await page.keyboard.type("#77")
    await sleep(1000)
    await clearToasts(page)
    // Only the agent whose pull request is number 77 is left, and its row says
    // which pull request it was found through and which repository it is from.
    await expectRows(page, ["fix-login-redirect"])
    await expectVisibleText(page, "Pull request #77 from acme/infra", { selector: "span.truncate" })
    return { x: 0, y: 60, width: 288, height: 180 }
  },
}
