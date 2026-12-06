// At rest a changed file row shows its git status marker where a pointed-at row
// shows the checkbox; the marker, the name and the counters must all sit on the
// row's vertical centre without the pointer anywhere near it, with the name's
// letters whole whether or not it has descenders.
const C = require("../changesCentring.js")

const NAMES = ["README.md", "checks-centring_typing.py"]

module.exports = {
  protects:
    "In the Changes pane a changed file row read through the status marker shown at rest keeps that marker, its name and its counters on the row's vertical centre with every letter drawn whole, on a computer and at phone width.",
  async run(ctx, H) {
    const by = await H.lib.agents()
    const session = by["fix-login-redirect"]
    H.expect(session, "the seeded workspace should have fix-login-redirect; it does not")
    await C.addToWorkspace(ctx, session.id, "printf 'one\\n' > checks-centring_typing.py", [NAMES[1]])

    for (const [where, options] of C.DEVICES) {
      const dev = await H.device(ctx, "computer", options)
      await C.openChanges(dev, session.id)
      for (const name of NAMES) {
        await C.expectRow(dev, {
          where,
          read: C.fileRow,
          arg: name,
          label: `the ${name} row`,
          parts: C.markerParts,
          restOnly: true,
        })
      }
    }
  },
}
