// The row's own menu has Close… on a row of several tabs, and it asks once about
// the whole row: the dialog says how many tabs will close, opens with Cancel
// focused, and Cancel leaves the row as it was. The tabs are added through the
// API, with the undo registered before they are made.
const { addTab, closeAddedTabsAfter, standaloneRow, stripWith } = require("../terminalRows.js")

module.exports = {
  protects:
    "On a computer, Close… in the menu of a terminal row with three tabs asks to close all three, says how many, opens with Cancel focused, and Cancel leaves the row and its tabs.",
  async run(ctx, H) {
    const { rowId, hash } = await standaloneRow(H)
    await closeAddedTabsAfter(ctx, H, rowId)
    await addTab(H, rowId)
    await addTab(H, rowId)

    const dev = await H.device(ctx, "computer")
    await H.goto(dev, hash)
    await H.drive(dev)
    const before = await stripWith(H, dev.page, 3, "the terminal row's strip to show its three tabs")

    // The pane header's ⋯ is the row's own menu; the list rows' and the pills'
    // carry the same name.
    await H.press(dev, { name: "^Terminal actions$", selector: "button", within: "header", mark: "opener" })
    await H.press(dev, { name: "^Close…$", selector: "[role=menuitem]" })
    const d = await H.waitForDialog(dev, "^Close all 3 tabs of ")
    const focus = await H.focused(dev.page)
    H.expect(
      focus.name === "Cancel" && !focus.typed,
      `the "${d.name}" dialog should open with focus on its Cancel button; focus is on ${focus.what}`,
    )
    H.expect(
      d.buttons.some((b) => b.name === "Close 3 tabs"),
      `the "${d.name}" dialog should offer "Close 3 tabs"; its buttons are ${d.buttons.map((b) => `"${b.name}"`).join(", ")}`,
    )

    await H.press(dev, { name: "^Cancel$", selector: "button", within: H.DIALOG })
    await H.waitForNoDialog(dev, "the close-all dialog on Cancel")
    const after = await stripWith(H, dev.page, 3, "the strip to still show three tabs after Cancel")
    H.expect(
      JSON.stringify(after.map((p) => p.text)) === JSON.stringify(before.map((p) => p.text)),
      `after Cancel the row should still show its tabs as ${before.map((p) => p.text).join(", ")}; it shows ${after.map((p) => p.text).join(", ")}`,
    )
    const left = await H.lib.get("/api/v1/workspace")
    const tabs = (left.terminals || []).filter((t) => t.row && t.row.id === rowId)
    H.expect(tabs.length === 3, `after Cancel the server should still hold the row's three tabs; it holds ${tabs.length}`)
  },
}
