// The Providers dialog open from Settings -> Configuration -> Edit agent providers…,
// showing the built-in and custom providers list beside the selected provider's form.
const {
  boxOf,
  clearToasts,
  clickText,
  expectDialogOpen,
  expectVisible,
  expectVisibleText,
  goto,
  sleep,
  steadyBox,
} = require("../lib.js")

module.exports = {
  file: "providers-dialog.png",
  viewport: "desktop",
  async shoot(page) {
    await goto(page, "")
    await clickText(page, "Settings")
    const config = await page.evaluate(() => {
      const el = [...document.querySelectorAll('[role="menuitem"]')].find((m) =>
        /^Configuration$/i.test((m.textContent || "").trim()),
      )
      if (!el) return null
      const r = el.getBoundingClientRect()
      return { x: r.x + r.width / 2, y: r.y + r.height / 2 }
    })
    if (!config) throw new Error("Settings menu has no Configuration submenu")
    await page.mouse.move(config.x, config.y)
    await sleep(500)
    await clickText(page, "^Edit agent providers…$", "[role=menuitem]")
    await sleep(1000)
    await clearToasts(page)
    await expectDialogOpen(page, "Providers")
    await expectVisibleText(page, "Built in: it keeps this name and cannot be deleted.", {
      what: "the built-in provider form",
    })
    await expectVisible(page, '[role="dialog"] [data-provider-mark="claude"]', "the Claude mark in the list")
    await expectVisible(page, '[role="dialog"] [data-provider-mark="robot"]', "the custom provider robot in the list")
    return await steadyBox(() => boxOf(page, ['[role="dialog"]']), { what: "the Providers dialog" })
  },
}
