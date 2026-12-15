// Provider marks in context: the sidebar showing an agent with its tool's mark
// beside agents wearing the fallback robot, the agent's tab strip with each
// tab's mark, and the Change provider submenu listing all five built-in marks
// alongside the robot.
const {
  SIDEBAR_ORDER,
  agents,
  boxOf,
  clearToasts,
  clickLabel,
  expectMenuOpen,
  expectNoCover,
  expectPanePainted,
  expectRows,
  expectVisible,
  goto,
  sleep,
  takeOver,
} = require("../lib.js")

module.exports = {
  file: "provider-marks.png",
  viewport: "desktop",
  async shoot(page) {
    const by = await agents()
    await goto(page, `#/agent/${by["refactor-cache"].id}`)
    await takeOver(page)
    await clearToasts(page)

    // The pane guard runs before the menu opens and is kept out of the replay
    // (`once`). It takes a screenshot, a screenshot makes the page fire a resize
    // event, and a base-ui menu can close on one; asked again with the menu open
    // it closed the menu now and then, and the scene refused with no menu open.
    await expectNoCover(page)
    await expectPanePainted(page, { once: true })

    // Select the first tab (claude) so Change provider lists codex, copilot,
    // fake (robot), grok and opencode with their own icons while claude sits
    // on the active tab pill and on refactor-cache's sidebar row.
    await page.evaluate(() => {
      const strip = document.querySelector('[aria-label="New agent tab"]').closest("[data-toast-clear]")
      strip.querySelector('[role="tab"]').click()
    })
    await sleep(500)
    await clickLabel(page, "Tab actions", 0)
    await sleep(300)

    const trigger = await page.evaluate(() => {
      const el = [...document.querySelectorAll('[role="menuitem"]')].find((e) =>
        /Change provider/i.test(e.textContent || ""),
      )
      if (!el) return null
      const r = el.getBoundingClientRect()
      return { x: r.x + r.width / 2, y: r.y + r.height / 2 }
    })
    if (!trigger) throw new Error("Tab actions menu has no Change provider item")
    await page.mouse.move(trigger.x, trigger.y)
    await sleep(500)
    await clearToasts(page)

    await expectNoCover(page)
    await expectRows(page, SIDEBAR_ORDER)
    await expectMenuOpen(page, "copilot")
    await expectVisible(page, '[data-provider-mark="claude"]', "the Claude mark")
    await expectVisible(page, '[data-provider-mark="codex"]', "the Codex mark")
    await expectVisible(page, '[data-provider-mark="copilot"]', "the Copilot mark")
    await expectVisible(page, '[data-provider-mark="grok"]', "the Grok mark")
    await expectVisible(page, '[data-provider-mark="opencode"]', "the OpenCode mark")
    await expectVisible(page, '[data-provider-mark="robot"]', "the fallback robot")

    const menus = await boxOf(page, ['[role="menu"]'], 14)
    const rows = await boxOf(page, ['[aria-label="Session actions"]'], 0)
    const right = Math.min(1440, Math.round(Math.max(menus.x + menus.width + 16, 760)))
    const bottom = Math.min(900, Math.round(Math.max(menus.y + menus.height + 24, rows.y + rows.height + 24)))
    return { x: 0, y: 0, width: right, height: bottom }
  },
}
