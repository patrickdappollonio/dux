// A folder whose contents could not be read shows a row with a status marker
// instead of a checkbox: the marker, its message and its Retry button must sit
// on the row's vertical centre like the rest of the pane's parts.
const C = require("../changesCentring.js")

const FOLDER = "checks-centring"
const WORKTREE = "/data/dux/worktrees/demo-api/fix-login-redirect"

module.exports = {
  protects:
    "In the Changes pane a folder's failed row, which shows a status marker instead of a checkbox, keeps that marker, its message and its Retry button on the row's vertical centre, on a computer and at phone width.",
  async run(ctx, H) {
    const by = await H.lib.agents()
    const session = by["fix-login-redirect"]
    H.expect(session, "the seeded workspace should have fix-login-redirect; it does not")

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
      await C.openChanges(dev, session.id)
      await H.waitFor(dev.page, C.fileRow, `the ${FOLDER}/ row in the Changes pane`, { arg: FOLDER })
      const message = await C.failFolderChildren(dev)
      await dev.page.evaluate((folder) => {
        const row = [...document.querySelectorAll('[role="row"][aria-level="2"]')].find((r) =>
          (r.textContent || "").includes(folder),
        )
        row.querySelector("button[aria-expanded]").click()
      }, FOLDER)
      const row = await H.waitFor(dev.page, C.failedRow, "the failed folder row", { arg: message })
      await C.restRow(dev)
      const rest = await C.centres(dev, row, C.failedParts)
      C.expectCentred(`${where}, with the pointer off the row`, rest.row, rest.parts)
    }
  },
}
