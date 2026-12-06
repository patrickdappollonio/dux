// A folder whose contents could not be read shows a row with a status marker
// instead of a checkbox: the marker, its message and its Retry button must sit
// on the row's vertical centre like the rest of the pane's parts, and the
// message's letters must be drawn whole.
const C = require("../changesCentring.js")

const FOLDER = "checks-centring/"

module.exports = {
  protects:
    "In the Changes pane a folder's failed row, which shows a status marker instead of a checkbox, keeps that marker, its message and its Retry button on the row's vertical centre with the message drawn whole, on a computer and at phone width.",
  async run(ctx, H) {
    const by = await H.lib.agents()
    const session = by["fix-login-redirect"]
    H.expect(session, "the seeded workspace should have fix-login-redirect; it does not")
    await C.addToWorkspace(
      ctx,
      session.id,
      "mkdir -p checks-centring && printf '\\000\\001' > checks-centring/one.bin && printf '\\000\\001' > checks-centring/two.bin",
      ["checks-centring"],
    )

    for (const [where, options] of C.DEVICES) {
      const dev = await H.device(ctx, "computer", options)
      await C.openChanges(dev, session.id)
      await H.waitFor(dev.page, C.fileRow, `the ${FOLDER} row in the Changes pane`, { arg: FOLDER })
      const message = await C.failFolderChildren(dev)
      await dev.page.evaluate((folder) => {
        const row = [...document.querySelectorAll('[role="row"][aria-level="2"]')].find((r) =>
          (r.textContent || "").includes(folder),
        )
        row.querySelector("button[aria-expanded]").click()
      }, FOLDER)
      await C.expectRow(dev, {
        where,
        read: C.failedRow,
        arg: message,
        label: "the failed folder row",
        parts: C.failedParts,
        restOnly: true,
      })
    }
  },
}
