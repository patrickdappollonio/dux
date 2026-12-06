// A section heading's word, its line counters and its count pill share one row
// and must share its vertical centre at rest and pointed at; the g of
// "Unstaged" hangs below the line and must be drawn whole.
const C = require("../changesCentring.js")

module.exports = {
  protects:
    "In the Changes pane a section heading's word, line counters and count pill sit on its row's vertical centre with the word's letters drawn whole, at rest and pointed at, on a computer and at phone width.",
  async run(ctx, H) {
    const by = await H.lib.agents()
    const session = by["fix-login-redirect"]
    H.expect(session, "the seeded workspace should have fix-login-redirect; it does not")

    for (const [where, options] of C.DEVICES) {
      const dev = await H.device(ctx, "computer", options)
      await C.openChanges(dev, session.id)
      await C.expectRow(dev, {
        where,
        read: C.headingRow,
        arg: "Unstaged",
        label: "the Unstaged heading",
        parts: C.headingParts,
      })
    }
  },
}
