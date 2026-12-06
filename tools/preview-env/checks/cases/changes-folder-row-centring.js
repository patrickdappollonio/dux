// A folder row carries a name, a file count, the selection checkbox and the ⋯,
// all of which must sit on its row's vertical centre like a file row's do.
const C = require("../changesCentring.js")

const FOLDER = "checks-centring"
const WORKTREE = "/data/dux/worktrees/demo-api/fix-login-redirect"

module.exports = {
  protects:
    "In the Changes pane a folder row's name, file count, checkbox and ⋯ sit on its row's vertical centre, at rest and pointed at, on a computer and at phone width.",
  async run(ctx, H) {
    const by = await H.lib.agents()
    const session = by["fix-login-redirect"]
    H.expect(session, "the seeded workspace should have fix-login-redirect; it does not")

    // An untracked directory with two binary files is the one way the listing
    // shows a folder row without line counters beside its count; removing it and
    // refreshing puts the workspace back.
    ctx.after(async () => {
      H.lib.containerSh(`rm -rf ${WORKTREE}/${FOLDER}`)
      await H.lib.api("POST", `/api/v1/sessions/${session.id}/git/refresh-changes`).catch(() => {})
    })
    H.lib.containerSh(
      `mkdir -p ${WORKTREE}/${FOLDER} && printf '\\000\\001' > ${WORKTREE}/${FOLDER}/one.bin && printf '\\000\\001' > ${WORKTREE}/${FOLDER}/two.bin`,
    )
    await H.lib.api("POST", `/api/v1/sessions/${session.id}/git/refresh-changes`)
    await H.until(
      async () => {
        const changes = await H.lib.get(`/api/v1/sessions/${session.id}/changes`)
        return (changes.unstaged || []).some((file) => file.path === FOLDER)
      },
      `the untracked folder ${FOLDER} to appear in the Changes pane`,
      { timeout: 10000 },
    )

    for (const [where, options] of [
      ["on a computer", { scale: 2 }],
      ["at phone width", { width: 390, height: 844, scale: 2 }],
    ]) {
      const dev = await H.device(ctx, "computer", options)
      await C.openChanges(dev, session.id, { panePercent: 40 })
      const row = await H.waitFor(dev.page, C.fileRow, `the ${FOLDER}/ row in the Changes pane`, { arg: FOLDER })
      await C.restRow(dev)
      const rest = await C.centres(dev, row, C.folderParts)
      C.expectCentred(`${where}, with the pointer off the row`, rest.row, rest.parts)
      await C.hoverRow(dev, row.row)
      const pointed = await H.waitFor(dev.page, C.fileRow, `the ${FOLDER}/ row while pointed at`, { arg: FOLDER })
      const hovered = await C.centres(dev, pointed, C.folderParts)
      C.expectCentred(`${where}, with the pointer over the row`, hovered.row, hovered.parts)
    }
  },
}
