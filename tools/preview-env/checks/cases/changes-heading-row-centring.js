// A section heading's word, its line counters and its count pill share one row
// and must share its vertical centre at rest and pointed at.
const C = require("../changesCentring.js")

module.exports = {
  protects:
    "In the Changes pane a section heading's word, line counters and count pill sit on its row's vertical centre, at rest and pointed at, on a computer and at phone width.",
  async run(ctx, H) {
    const by = await H.lib.agents()
    const session = by["fix-login-redirect"]
    H.expect(session, "the seeded workspace should have fix-login-redirect; it does not")

    for (const [where, options] of [
      ["on a computer", { scale: 2 }],
      ["at phone width", { width: 390, height: 844, scale: 2 }],
    ]) {
      const dev = await H.device(ctx, "computer", options)
      await C.openChanges(dev, session.id)
      const row = await H.waitFor(dev.page, C.headingRow, "the Unstaged heading", { arg: "Unstaged" })
      await C.restRow(dev)
      const rest = await C.centres(dev, row, C.headingParts)
      C.expectCentred(`${where}, with the pointer off the heading`, rest.row, rest.parts)
      await C.hoverRow(dev, row.row)
      const pointed = await H.waitFor(dev.page, C.headingRow, "the Unstaged heading while pointed at", {
        arg: "Unstaged",
      })
      const hovered = await C.centres(dev, pointed, C.headingParts)
      C.expectCentred(`${where}, with the pointer over the heading`, hovered.row, hovered.parts)
    }
  },
}
