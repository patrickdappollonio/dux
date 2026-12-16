// The Macros dialog with a macro open for editing: Delete… at the left of the
// bottom bar, set apart from Cancel and Save.
const {
  agents,
  boxOf,
  clearToasts,
  clickLabel,
  clickText,
  expectDialogOpen,
  expectVisibleText,
  goto,
  sleep,
  steadyBox,
  takeOver,
} = require("../lib.js")

module.exports = {
  file: "macros-dialog.png",
  viewport: "desktop",
  async shoot(page) {
    const by = await agents()
    await goto(page, `#/agent/${by["refactor-cache"].id}`)
    await takeOver(page)
    await clearToasts(page)
    await clickLabel(page, "Run a macro")
    await clickText(page, "Edit macros", '[data-testid="macro-popover"] *,[role="dialog"] *,a,button')
    await sleep(1200)
    await clearToasts(page)
    await expectDialogOpen(page, "Macros")
    await expectVisibleText(page, "Delete…", { selector: '[role="dialog"] button', what: "Delete… in the bottom bar" })
    await expectVisibleText(page, "Save", { selector: '[role="dialog"] button', what: "Save in the bottom bar" })
    return await steadyBox(() => boxOf(page, ['[role="dialog"]']), { what: "the Macros dialog" })
  },
}
