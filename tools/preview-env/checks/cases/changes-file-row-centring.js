// A changed file's name and line counters are text: centred by their cap band,
// beside a checkbox and a ⋯ centred by their boxes, and drawn whole. README.md
// has no descenders and checks-centring_typing.py has an underscore, p, y and g,
// so both kinds of name must land on the same line with nothing cut off.
const C = require("../changesCentring.js")

const NAMES = ["README.md", "checks-centring_typing.py"]

module.exports = {
  protects:
    "In the Changes pane a changed file's name, line counters, checkbox and ⋯ sit on its row's vertical centre, and every letter of the name, descenders and underscores included, is drawn whole, at rest and pointed at, on a computer and at phone width.",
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
          parts: C.fileParts,
        })
      }
    }
  },
}
