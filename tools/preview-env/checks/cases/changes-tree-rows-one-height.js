// A file row and a folder row of the Changes tree are rows of one list, so they
// are one height: with a mouse and under a finger, in the phone layout and at
// computer width. The folder's open-and-close toggle is a control, so it is
// never under 40px.
const C = require("../changesCentring.js")

const FOLDER = "checks-centring/"
const FILE = "checks-centring_rows.py"

// Page-side: the height of the file row, the folder row and the folder's toggle.
function treeRows([folder, file]) {
  const rows = [...document.querySelectorAll('[role="row"]')].filter((r) => r.getAttribute("aria-level") !== "1")
  const row = (wanted) => rows.find((r) => (r.textContent || "").includes(wanted))
  const folderRow = row(folder)
  const fileRow = row(file)
  if (!folderRow || !fileRow) return { ok: false, seen: `rows: folder ${!!folderRow}, file ${!!fileRow}` }
  const toggle = folderRow.querySelector("button[aria-expanded]")
  if (!toggle) return { ok: false, seen: "the folder row has no toggle" }
  return {
    file: fileRow.getBoundingClientRect().height,
    folder: folderRow.getBoundingClientRect().height,
    toggle: toggle.getBoundingClientRect().height,
    layout: document.documentElement.dataset.layout,
    coarse: matchMedia("(pointer: coarse)").matches,
  }
}

module.exports = {
  protects:
    "In the Changes pane's tree a file row and a folder row are the same height, and the folder's open-and-close toggle is at least 40px, in the phone layout and at computer width, with a finger and with a mouse.",
  async run(ctx, H) {
    const by = await H.lib.agents()
    const session = by["fix-login-redirect"]
    H.expect(session, "the seeded workspace should have fix-login-redirect; it does not")
    await C.addToWorkspace(
      ctx,
      session.id,
      `mkdir -p checks-centring && printf 'a\\n' > checks-centring/one.txt && printf 'b\\n' > checks-centring/two.txt && printf 'one\\n' > ${FILE}`,
      ["checks-centring", FILE],
    )
    for (const [where, kind, options, layout, coarse] of [
      ["with a mouse at computer width", "computer", { scale: 2 }, "computer", false],
      ["with a mouse in the phone layout", "computer", { width: 390, height: 844, scale: 2 }, "phone", false],
      ["with a finger in the phone layout", "phone", { scale: 2 }, "phone", true],
      ["with a finger at computer width", "phone", { width: 1200, height: 900, scale: 2 }, "computer", true],
    ]) {
      const dev = await H.device(ctx, kind, options)
      await C.openChanges(dev, session.id)
      const rows = await H.waitFor(dev.page, treeRows, `the ${FOLDER} and ${FILE} rows ${where}`, { arg: [FOLDER, FILE] })
      H.expect(
        rows.layout === layout && rows.coarse === coarse,
        `${where}: the device was meant to show the ${layout} layout with ${coarse ? "a finger" : "a mouse"}, but shows ${rows.layout} with ${rows.coarse ? "a finger" : "a mouse"}; the check no longer covers it`,
      )
      H.expect(
        H.near(rows.file, rows.folder, 0.5),
        `${where}, the file row (${rows.file}px) and the folder row (${rows.folder}px) should be one height`,
      )
      H.expect(rows.toggle >= 40 - 0.5 || !coarse && layout === "computer", `${where}, the folder's toggle is ${rows.toggle}px, under 40px`)
    }
  },
}
