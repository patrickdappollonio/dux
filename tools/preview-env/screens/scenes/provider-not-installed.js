// The provider chooser beside an agent's new-tab button, listing a provider whose
// command is not installed with the warning icon next to its name, and the icon's
// tooltip open naming the command.
const {
  agents,
  boxOf,
  clearToasts,
  expectMenuOpen,
  expectNoCover,
  expectPanePainted,
  expectVisible,
  expectVisibleText,
  goto,
  sleep,
  takeOver,
} = require("../lib.js")

module.exports = {
  file: "provider-not-installed.png",
  viewport: "desktop",
  async shoot(page) {
    const by = await agents()
    await goto(page, `#/agent/${by["refactor-cache"].id}`)
    await takeOver(page)
    await clearToasts(page)
    await page.evaluate(() => {
      document.querySelector('[aria-label="Choose provider for the new agent tab"]').click()
    })
    await sleep(700)
    await expectMenuOpen(page, "codex")
    // Press the icon beside the first provider the container has no command for: a
    // press on it opens the sentence beside the row and goes no further.
    const icon = await page.evaluate(() => {
      const el = document.querySelector('[role="menu"] [role="menuitem"] [role="img"]')
      if (!el) return null
      const r = el.getBoundingClientRect()
      return { x: r.x + r.width / 2, y: r.y + r.height / 2 }
    })
    if (!icon) throw new Error("the provider chooser lists no provider with a warning icon")
    await page.mouse.click(icon.x, icon.y)
    await sleep(800)
    await expectNoCover(page)
    await expectPanePainted(page)
    await expectVisible(page, '[role="menu"] [role="menuitem"] [role="img"]', "the warning icon beside a provider")
    await expectVisible(page, '[role="tooltip"], [data-slot="tooltip-content"]', "the warning's tooltip")
    await expectVisibleText(page, "not installed", { what: "the tooltip's sentence" })
    return await boxOf(page, ['[role="menu"]', '[role="tooltip"]', '[data-slot="tooltip-content"]'], 12)
  },
}
