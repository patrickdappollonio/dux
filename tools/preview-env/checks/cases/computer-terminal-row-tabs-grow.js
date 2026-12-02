// A standalone terminal row grows with the strip's + to three tabs, and the
// list keeps one row for it that says "3 tabs". The tabs the check adds are put
// away afterwards, and that undo is registered before the first one is made.
const { closeAddedTabsAfter, standaloneRow, stripWith } = require("../terminalRows.js")

// The list's terminal rows as text. An idle terminal's row is named "Terminal",
// which no agent's is, and an agent row may say "3 tabs" too.
const listRows = (page) =>
  page.evaluate(() =>
    [...document.querySelectorAll("[data-sidebar-row]")]
      .filter((r) => r.getBoundingClientRect().height > 1)
      .map((r) => (r.textContent || "").replace(/\s+/g, " ").trim())
      .filter((text) => text.startsWith("Terminal")),
  )

module.exports = {
  protects:
    "On a computer, a standalone terminal row grows with the strip's + from one tab to three, and the list shows one row for it that says 3 tabs while the strip shows three pills.",
  async run(ctx, H) {
    const { rowId, hash } = await standaloneRow(H)
    await closeAddedTabsAfter(ctx, H, rowId)

    const dev = await H.device(ctx, "computer")
    await H.goto(dev, hash)
    await H.drive(dev)
    await stripWith(H, dev.page, 1, "the row's strip to show its one tab")
    const rowsBefore = (await listRows(dev.page)).length

    for (const want of [2, 3]) {
      await H.press(dev, { name: "^New terminal tab$", selector: "button" })
      await stripWith(H, dev.page, want, `the strip to show ${want} tabs after the + was pressed`)
    }

    const rows = await H.until(async () => {
      const now = await listRows(dev.page)
      return now.some((r) => /(^|\D)3 tabs\b/.test(r)) ? now : null
    }, "the list to show a row saying 3 tabs")
    const saying = rows.filter((r) => /(^|\D)3 tabs\b/.test(r))
    H.expect(saying.length === 1, `the list should show exactly one terminal row saying "3 tabs"; it shows ${saying.length}: ${JSON.stringify(saying)}`)
    H.expect(
      rows.length === rowsBefore,
      `growing the row to three tabs should leave the list with its ${rowsBefore} terminal rows; it has ${rows.length}: ${JSON.stringify(rows)}`,
    )
  },
}
