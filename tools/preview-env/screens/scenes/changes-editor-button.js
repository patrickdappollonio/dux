// The Changes pane's header: its Editor button beside the ⋯ menu, with the top
// of the changed-file list under it.
const {
  agents,
  boxOf,
  clearToasts,
  expectNoCover,
  expectVisible,
  expectVisibleText,
  goto,
  sleep,
  takeOver,
} = require("../lib.js")

module.exports = {
  file: "changes-editor-button.png",
  viewport: "desktop",
  async shoot(page) {
    const by = await agents()
    await goto(page, `#/agent/${by["fix-login-redirect"].id}`)
    await takeOver(page)
    await sleep(1500)
    await page.mouse.move(4, 4)
    await clearToasts(page)
    await expectNoCover(page)
    await expectVisibleText(page, "Changes", { selector: "#changes-pane *", what: "the pane's title" })
    await expectVisible(page, '#changes-pane [aria-label="Changes actions"]', "the header's ⋯ button")
    await expectVisibleText(page, "Editor", { selector: "#changes-pane button", what: "the Editor button" })
    await expectVisibleText(page, "README.md", { selector: "#changes-pane *", what: "a changed file under the header" })
    const pane = await boxOf(page, ["#changes-pane"])
    return { x: Math.round(pane.x), y: Math.round(pane.y), width: Math.round(pane.width), height: 270 }
  },
}
