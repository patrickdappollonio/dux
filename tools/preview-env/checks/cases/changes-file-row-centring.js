// A changed file's name and line counters are text: their line boxes can sit
// dead centre while the glyphs hang a pixel or two above it, beside a checkbox
// and a ⋯ that really are centred. This measures the ink at rest and pointed
// at, on a computer and at phone width.
const C = require("../changesCentring.js")

module.exports = {
  protects:
    "In the Changes pane a changed file's name, line counters, checkbox and ⋯ sit on its row's vertical centre, at rest and pointed at, on a computer and at phone width.",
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
      const row = await H.waitFor(dev.page, C.fileRow, "the README.md row in the Changes pane", { arg: "README.md" })
      await C.restRow(dev)
      const rest = await C.centres(dev, row, C.fileParts)
      C.expectCentred(`${where}, with the pointer off the row`, rest.row, rest.parts)
      await C.hoverRow(dev, row.row)
      const pointed = await H.waitFor(dev.page, C.fileRow, "the README.md row while pointed at", { arg: "README.md" })
      const hovered = await C.centres(dev, pointed, C.fileParts)
      C.expectCentred(`${where}, with the pointer over the row`, hovered.row, hovered.parts)
    }
  },
}
