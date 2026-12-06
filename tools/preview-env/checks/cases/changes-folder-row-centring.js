// A folder row carries a name, a file count, a +N counter, the selection
// checkbox and the ⋯. At the pane's default width the +N does not fit beside the
// count and drops whole onto the line's hidden second line, where a screen
// reader still reads it; the line a person sees must still sit on the row's
// centre, and no figure may be left half shown.
const C = require("../changesCentring.js")

const FOLDER = "checks-centring/"

module.exports = {
  protects:
    "In the Changes pane a folder row's name, figures, checkbox and ⋯ sit on its row's vertical centre with every letter drawn whole, and a figure that does not fit is hidden whole rather than half shown, at the pane's default width and a wider one, at rest and pointed at, on a computer and at phone width.",
  async run(ctx, H) {
    const by = await H.lib.agents()
    const session = by["fix-login-redirect"]
    H.expect(session, "the seeded workspace should have fix-login-redirect; it does not")

    // An untracked directory of text files shows as one folder row with a file
    // count and a +N counter.
    await C.addToWorkspace(
      ctx,
      session.id,
      "mkdir -p checks-centring && printf 'a\\nb\\n' > checks-centring/one.txt && printf 'c\\n' > checks-centring/two.txt",
      ["checks-centring"],
    )

    for (const [where, options, panePercent, wraps] of [
      ["on a computer at the pane's default width", C.DEVICES[0][1], null, true],
      ["on a computer with a wider pane", C.DEVICES[0][1], 40, false],
      ["at phone width", C.DEVICES[1][1], null, false],
    ]) {
      const dev = await H.device(ctx, "computer", options)
      await C.openChanges(dev, session.id, { panePercent })
      const row = await C.expectRow(dev, {
        where,
        read: C.fileRow,
        arg: FOLDER,
        label: `the ${FOLDER} row`,
        parts: C.folderParts,
      })
      const hidden = row.figures.filter((f) => !f.shown).map((f) => f.text)
      if (wraps) {
        H.expect(
          hidden.length > 0,
          `${where}, the ${FOLDER} row was meant to wrap a figure onto its hidden line, but shows ${row.figures.map((f) => `"${f.text}"`).join(" and ")}; the check no longer covers a wrapped row`,
        )
      } else {
        H.expect(hidden.length === 0, `${where}, the ${FOLDER} row hides ${hidden.join(" and ")}, which fits on its line`)
      }
    }
  },
}
