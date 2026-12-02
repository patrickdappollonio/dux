// On a phone a terminal row's strip sits under the header, and picking its other
// pill shows that tab. The second tab is added through the API, with the undo
// registered before it is made.
const { addTab, closeAddedTabsAfter, standaloneRow, stripWith } = require("../terminalRows.js")

// The strip's box, the header's, and which pill is selected.
const layout = (page) =>
  page.evaluate(() => {
    const strip = [...document.querySelectorAll('[data-testid="terminal-row-strip"]')].find((s) => s.getBoundingClientRect().width > 0)
    const header = [...document.querySelectorAll("header")].find((h) => h.getBoundingClientRect().width > 0)
    if (!strip || !header) return null
    const s = strip.getBoundingClientRect()
    return {
      stripTop: s.top,
      stripBottom: s.bottom,
      headerBottom: header.getBoundingClientRect().bottom,
      selected: [...strip.querySelectorAll('[role="tab"]')].map((p) => p.getAttribute("aria-selected") === "true"),
      hash: location.hash,
    }
  })

module.exports = {
  protects:
    "On a phone, a terminal row with two tabs shows its strip under the header, and tapping the other pill selects that tab and moves the address to it.",
  async run(ctx, H) {
    const { rowId, hash } = await standaloneRow(H)
    await closeAddedTabsAfter(ctx, H, rowId)
    await addTab(H, rowId)

    const dev = await H.device(ctx, "phone")
    // A phone shows the terminal on its own screen, with no sidebar row and no
    // pane wrapper to wait for.
    await H.goto(dev, hash, {
      ready: () => document.querySelector('[data-testid="terminal-container"]') !== null,
      what: "the terminal screen to load",
    })
    await H.drive(dev)
    const pills = await stripWith(H, dev.page, 2, "the terminal row's strip to show its two tabs")
    const first = await layout(dev.page)
    H.expect(
      Math.abs(first.stripTop - first.headerBottom) <= 1,
      `the strip should start where the header ends (${Math.round(first.headerBottom)}); it starts at ${Math.round(first.stripTop)}`,
    )
    H.expect(
      JSON.stringify(first.selected) === "[true,false]",
      `the row opened on its first tab, so the first pill should be the selected one; the pills read ${JSON.stringify(first.selected)}`,
    )

    await dev.page.touchscreen.tap(pills[1].x, pills[1].y)
    const second = await H.until(async () => {
      const now = await layout(dev.page)
      return now && now.selected[1] ? now : null
    }, "the second pill to become the selected one after a tap on it")
    H.expect(
      second.selected[0] === false && second.hash !== first.hash,
      `tapping the second pill should select it alone and move the address off ${first.hash}; the pills read ${JSON.stringify(second.selected)} at ${second.hash}`,
    )
  },
}
