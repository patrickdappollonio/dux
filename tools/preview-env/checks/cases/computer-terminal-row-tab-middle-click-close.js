// A middle click on a tab of a terminal row asks "Close terminal?" and does
// nothing more, so Cancel leaves the tabs, in the order they had. The row gets
// its extra tabs through the API, and the undo is registered before they are made.
const { addTab, closeAddedTabsAfter, standaloneRow, stripWith } = require("../terminalRows.js")

module.exports = {
  protects:
    "On a computer, a real middle-button click on a tab of a terminal row with several tabs opens the Close terminal confirmation, and after Cancel the tabs are still there in the same order.",
  async run(ctx, H) {
    const { rowId, hash } = await standaloneRow(H)
    await closeAddedTabsAfter(ctx, H, rowId)
    await addTab(H, rowId)
    await addTab(H, rowId)

    const dev = await H.device(ctx, "computer")
    await H.goto(dev, hash)
    await H.drive(dev)
    const before = await stripWith(H, dev.page, 3, "the terminal row's strip to show its three tabs")

    const target = before[1]
    await dev.page.mouse.click(target.x, target.y, { button: "middle" })
    await H.waitForDialog(dev, "^Close .+\\?$")
    const dialog = await H.topDialog(dev.page)
    H.expect(
      !/\ball \d+ tabs\b/.test(dialog.name),
      `a middle click on one tab should ask about closing that terminal, not the whole row; the dialog is titled "${dialog.name}"`,
    )
    await H.press(dev, { name: "^Cancel$", selector: "button", within: H.DIALOG })
    await H.waitForNoDialog(dev, "the Close terminal dialog on Cancel")

    const after = await stripWith(H, dev.page, 3, "the strip to still show three tabs after Cancel")
    H.expect(
      JSON.stringify(after.map((p) => p.text)) === JSON.stringify(before.map((p) => p.text)),
      `after Cancel on the Close terminal dialog the row should still show its tabs as ${before.map((p) => p.text).join(", ")}; it shows ${after.map((p) => p.text).join(", ")}`,
    )
  },
}
