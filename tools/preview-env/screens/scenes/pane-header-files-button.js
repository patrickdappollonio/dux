// The centre pane's header with the Changes pane hidden: the button that counts
// the agent's changed files among the header's other controls.
const {
  agents,
  api,
  clearToasts,
  clickLabel,
  clickText,
  expectNoCover,
  expectVisible,
  goto,
  sleep,
  takeOver,
} = require("../lib.js")

module.exports = {
  file: "pane-header-files-button.png",
  viewport: "desktop",
  async shoot(page, { after }) {
    // Hiding the pane is a saved preference, not the browser's: the pane comes
    // back after the shot, or every later scene finds no Changes pane.
    after(() => api("PUT", "/api/v1/ui/changes-pane", { visible: true }))
    await api("PUT", "/api/v1/ui/changes-pane", { visible: true })
    const by = await agents()
    await goto(page, `#/agent/${by["fix-login-redirect"].id}`)
    await takeOver(page)
    await sleep(1500)
    // Hidden through the pane's own menu item.
    await clickLabel(page, "Changes actions")
    await sleep(600)
    await clickText(page, "^Hide Changes pane$", "[role=menuitem]")
    await sleep(1200)
    await page.mouse.move(4, 4)
    await clearToasts(page)
    await expectNoCover(page)
    await expectVisible(page, '[aria-label^="Show Changes pane"]', "the changed-files button")
    const label = await page.evaluate(
      () => document.querySelector('[aria-label^="Show Changes pane"]')?.textContent.trim() || "",
    )
    if (!/^\d+ files?$/.test(label)) throw new Error(`pane-header-files-button: the button reads "${label}", not a file count`)
    return { x: 288, y: 0, width: 1152, height: 56 }
  },
}
