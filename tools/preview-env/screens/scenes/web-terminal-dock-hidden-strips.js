// An agent with one tab and one terminal and the strips hidden: a thin divider
// with a grip, and the layout buttons floating in a squared control at its right end.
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
  file: "web-terminal-dock-hidden-strips.png",
  viewport: "desktop",
  async shoot(page, { after }) {
    // The preview volume keeps the config it was first seeded with, which may
    // still say the old side; a fresh install has the banner on top.
    await api("PATCH", "/api/v1/config/settings", { ui: { pr_banner_position: "top" } })
    const by = await agents()
    const id = by["fix-login-redirect"].id
    after(await dockTerminals(id, 1))
    await goto(page, `#/agent/${id}`)
    await takeOver(page)
    await sleep(2500)
    await clearToasts(page)
    await expectNoCover(page)
    // The browser reopens an agent in its last layout, so a scene may have left
    // terminals hidden or maximized; the control's own button restores the split.
    await page.evaluate(() => {
      const back = document.querySelector(
        '[aria-label="Show terminals"], [aria-label="Restore the split"]',
      )
      if (back) back.click()
    })
    await sleep(800)
    await expectVisible(page, '[data-testid="stack-layout-control"]', "the floating layout control")
    // The line itself is 1px, under the guard's minimum, so the grip stands for it.
    await expectVisible(page, '[data-testid="dock-divider-grip"]', "the divider's grip")
    return { x: 0, y: 0, width: 1440, height: 900 }
  },
}
