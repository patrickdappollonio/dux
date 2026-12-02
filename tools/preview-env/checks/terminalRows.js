// What the checks of a terminal row's tabs share: the seeded standalone row, how
// it grows through the API, and how its extra tabs are put away again.

// The tabs of the row `rowId`, first tab first.
async function rowTabs(H, rowId) {
  const terminals = (await H.lib.get("/api/v1/workspace")).terminals || []
  return terminals.filter((t) => t.row && t.row.id === rowId).sort((a, b) => a.row.tab_index - b.row.tab_index)
}

// The seeded standalone terminal row, named by its first tab.
async function standaloneRow(H) {
  const terminals = (await H.lib.get("/api/v1/workspace")).terminals || []
  const first = terminals.find((t) => t.owner.kind === "standalone" && t.row && t.row.tab_index === 0)
  H.expect(first, "the seeded workspace should hold a standalone terminal row; it holds none")
  return { rowId: first.row.id, first: first.id, hash: `#/terminal/${first.id}` }
}

// Puts away every tab of `rowId` that was not there when this was called, once
// the check ends, pass or fail. Call it before the check adds a tab.
async function closeAddedTabsAfter(ctx, H, rowId) {
  const own = (await rowTabs(H, rowId)).map((t) => t.id)
  ctx.after(async () => {
    for (const t of await rowTabs(H, rowId)) {
      if (own.includes(t.id)) continue
      await H.lib.api("DELETE", `/api/v1/terminals/${t.id}?force_connected=true`).catch(() => {})
    }
  })
}

async function addTab(H, rowId) {
  await H.lib.api("POST", `/api/v1/terminal-rows/${rowId}/terminals`)
}

// The pills of the row strip on screen, left to right, with where each one is.
function stripPills(page) {
  return page.evaluate(() => {
    const strip = [...document.querySelectorAll('[data-testid="terminal-row-strip"]')].find(
      (s) => s.getBoundingClientRect().width > 0,
    )
    if (!strip) return null
    return [...strip.querySelectorAll('[role="tab"]')]
      .map((el) => {
        const r = el.getBoundingClientRect()
        return { text: (el.textContent || "").trim(), x: r.x + r.width / 2, y: r.y + r.height / 2, w: r.width }
      })
      .filter((p) => p.w > 0)
  })
}

// Waits until the strip on screen shows `count` pills, and returns them.
function stripWith(H, page, count, what) {
  return H.until(async () => {
    const found = await stripPills(page)
    return found && found.length === count ? found : null
  }, what)
}

module.exports = { addTab, closeAddedTabsAfter, rowTabs, standaloneRow, stripPills, stripWith }
