// The New standalone agent dialog's first step: only a name, the line saying
// where dux will create the folder, the pet-name box, the provider, and the way
// on to an existing folder or project.
const {
  boxOf,
  clearToasts,
  expectDialogOpen,
  expectVisibleText,
  goto,
  openLauncherEntry,
  sleep,
} = require("../lib.js")

module.exports = {
  file: "standalone-name-step.png",
  viewport: "desktop",
  async shoot(page) {
    await goto(page, "")
    await openLauncherEntry(page, "new-standalone-agent")
    await sleep(1200)
    // The first field takes focus on open; the picture is of the form at rest.
    await page.evaluate(() => document.activeElement?.blur())
    await page.mouse.move(4, 4)
    await sleep(500)
    await clearToasts(page)
    await expectDialogOpen(page, "New standalone agent")
    await expectVisibleText(page, "dux creates the folder.", {
      selector: '[role="dialog"] *',
      what: "the line saying where the folder goes",
    })
    await expectVisibleText(page, "Use randomized pet name", { selector: '[role="dialog"] *' })
    await expectVisibleText(page, "Provider", { selector: '[role="dialog"] *' })
    await expectVisibleText(page, "Use an existing folder or project…", {
      selector: '[role="dialog"] button',
    })
    return await boxOf(page, ['[role="dialog"]'], 12)
  },
}
