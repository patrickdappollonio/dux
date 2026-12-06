// At rest a changed file row shows its git status marker where a pointed-at row
// shows the checkbox; the marker, the name and the counters must all sit on the
// row's vertical centre without the pointer anywhere near it.
const C = require("../changesCentring.js")

module.exports = {
  protects:
    "In the Changes pane a changed file row read through the status marker shown at rest keeps that marker, its name and its counters on the row's vertical centre, on a computer and at phone width.",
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
      const rest = await C.centres(dev, row, C.markerParts)
      C.expectCentred(`${where}, with the pointer off the row`, rest.row, rest.parts)
    }
  },
}
