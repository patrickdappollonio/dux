// An agent with two terminals docked under it: its tab strip on top, the dock's
// strip and the terminal below, and the layout buttons at the strip's right end.
const {
  api,
  agents,
  clearToasts,
  dockTerminals,
  expectNoCover,
  expectVisible,
  goto,
  sleep,
  takeOver,
} = require("../lib.js")

module.exports = {
  file: "web-terminal-dock.png",
  viewport: "desktop",
  async shoot(page, { after }) {
    // The preview volume keeps the config it was first seeded with, which may
    // still say the old side; a fresh install has the banner on top.
    await api("PATCH", "/api/v1/config/settings", { ui: { pr_banner_position: "top" } })
    const by = await agents()
    const id = by["fix-login-redirect"].id
    after(await dockTerminals(id, 2))
    await goto(page, `#/agent/${id}`)
    await takeOver(page)
    await sleep(2500)
    await clearToasts(page)
    await expectNoCover(page)
    await expectVisible(page, '[data-testid="dock-strip"]', "the dock strip")
    await expectVisible(page, '[aria-label="Maximize terminal"]', "the maximize button")
    await expectVisible(page, '[aria-label="Hide terminals"]', "the hide button")
    return { x: 0, y: 0, width: 1440, height: 900 }
  },
}
