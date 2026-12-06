// A folder whose contents could not be read shows a row with a status marker
// instead of a checkbox: the marker, its message and its Retry button must sit
// on the row's vertical centre like the rest of the pane's parts, and the
// message's letters must be drawn whole. A folder already open whose contents
// could not be refreshed shows a Retry on its own row beside the row's ⋯, and
// the two are one height.
const C = require("../changesCentring.js")

const FOLDER = "checks-centring/"

// Page-side: the open folder's row once it says it could not refresh, with the
// heights of its Retry and its ⋯.
function refreshFailedRow(folder) {
  const row = [...document.querySelectorAll('[role="row"][aria-level="2"]')].find((r) =>
    (r.textContent || "").includes(folder),
  )
  if (!row) return { ok: false, seen: `no row for ${folder}` }
  const retry = [...row.querySelectorAll("button")].find((b) => /^Couldn't refresh/.test(window.__checkNameOf(b)))
  if (!retry) return { ok: false, seen: `the ${folder} row shows no Retry` }
  const menu = row.querySelector('button[aria-label^="Actions for"]')
  if (!menu) return { ok: false, seen: `the ${folder} row has no ⋯` }
  const box = (el) => {
    const r = el.getBoundingClientRect()
    return { x: r.x, y: r.y, width: r.width, height: r.height }
  }
  return { row: box(row), retry: box(retry), menu: box(menu) }
}

module.exports = {
  protects:
    "In the Changes pane a folder's failed row, which shows a status marker instead of a checkbox, keeps that marker, its message and its Retry button on the row's vertical centre with the message drawn whole, and an open folder that could not refresh shows its Retry and its ⋯ at one height, on a computer and at phone width.",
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

    let added = 0
    for (const [where, options] of C.DEVICES) {
      const dev = await H.device(ctx, "computer", options)
      await C.openChanges(dev, session.id)
      await H.waitFor(dev.page, C.fileRow, `the ${FOLDER} row in the Changes pane`, { arg: FOLDER })
      const toggle = (folder) => {
        const row = [...document.querySelectorAll('[role="row"][aria-level="2"]')].find((r) =>
          (r.textContent || "").includes(folder),
        )
        row.querySelector("button[aria-expanded]").click()
      }

      // Opened while its contents can be read, then refreshed when they cannot.
      await dev.page.evaluate(toggle, FOLDER)
      await H.waitFor(
        dev.page,
        () => document.querySelector('[role="row"][aria-level="3"]') !== null,
        `the contents of ${FOLDER}`,
      )
      const message = await C.failFolderChildren(dev)
      added += 1
      await C.addToWorkspace(ctx, session.id, `printf '\\000' > checks-centring/more-${added}.bin`, ["checks-centring"])
      const first = await H.waitFor(dev.page, refreshFailedRow, `the ${FOLDER} row to say it could not refresh`, {
        arg: FOLDER,
        timeout: 10000,
      })
      await C.hoverRow(dev, first.row)
      const failed = await H.waitFor(dev.page, refreshFailedRow, `the ${FOLDER} row pointed at`, { arg: FOLDER })
      H.expect(
        H.near(failed.retry.height, failed.menu.height, 0.5),
        `${where}, the ${FOLDER} row's Retry (${failed.retry.height}px) and its ⋯ (${failed.menu.height}px) should be one height`,
      )
      await C.restRow(dev)

      // Closed and opened again, its contents now fail to load at all.
      await dev.page.evaluate(toggle, FOLDER)
      await dev.page.evaluate(toggle, FOLDER)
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
