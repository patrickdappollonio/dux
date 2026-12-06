// While the pane's filter highlights a match inside a file name, and while a
// long name is shortened with an ellipsis, every letter left on screen, the
// highlight behind the match and the counters must be drawn whole and stay on
// the row's centre.
const C = require("../changesCentring.js")

const SHORT = "checks-centring_typing.py"
const LONG = "checks-centring_a_long_module_name_kept_for_the_ellipsis_typing.py"

module.exports = {
  protects:
    "In the Changes pane a file name shortened with an ellipsis, and a match the filter highlights inside a name, are drawn whole with nothing cut off above or below and stay on the row's vertical centre, at rest and pointed at, on a computer and at phone width.",
  async run(ctx, H) {
    const by = await H.lib.agents()
    const session = by["fix-login-redirect"]
    H.expect(session, "the seeded workspace should have fix-login-redirect; it does not")
    await C.addToWorkspace(ctx, session.id, `printf 'one\\n' > ${SHORT} && printf 'one\\n' > ${LONG}`, [SHORT, LONG])

    for (const [where, options] of C.DEVICES) {
      const dev = await H.device(ctx, "computer", options)
      await C.openChanges(dev, session.id)
      await C.filterChanges(dev, "typ")
      for (const name of [SHORT, LONG]) {
        const row = await C.expectRow(dev, {
          where: `${where}, filtered on "typ"`,
          read: C.fileRow,
          arg: name,
          label: `the ${name} row`,
          parts: C.fileParts,
        })
        H.expect(
          row.name.marks.length > 0,
          `${where}, the ${name} row shows no highlight for "typ", so the check no longer covers one`,
        )
        if (name === LONG) {
          H.expect(
            row.name.truncated,
            `${where}, the ${name} row shows its whole name, so the check no longer covers a name shortened with an ellipsis`,
          )
        }
      }
    }
  },
}
