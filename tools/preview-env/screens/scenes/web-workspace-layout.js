// The three-pane desktop workspace: the sidebar, a working agent's terminal,
// and its changed files.
const {
  api,
  SIDEBAR_ORDER,
  agents,
  clearToasts,
  expectNoCover,
  expectPanePainted,
  expectRows,
  expectStateWord,
  freshen,
  goto,
  sleep,
  takeOver,
} = require("../lib.js")

module.exports = {
  file: "web-workspace-layout.png",
  viewport: "desktop",
  async shoot(page) {
    // The preview volume keeps the config it was first seeded with, which may
    // still say the old side; a fresh install has the banner on top.
    await api("PATCH", "/api/v1/config/settings", { ui: { pr_banner_position: "top" } })
    const by = await agents()
    // A fixture that has been streaming for minutes fills the pane with test
    // batches; five seconds is a session that just came up.
    await freshen(by["fix-login-redirect"].id, 5)
    await goto(page, `#/agent/${by["fix-login-redirect"].id}`)
    await takeOver(page)
    await sleep(2500)
    await clearToasts(page)
    // All three panes the caption names: the six rows on the left, a terminal
    // with a session on it in the middle, and the state word that says the
    // agent is working. This picture went out once with the pane still reading
    // "Attaching…".
    await expectNoCover(page)
    await expectPanePainted(page)
    await expectRows(page, SIDEBAR_ORDER)
    await expectStateWord(page, "fix-login-redirect", "Working")
    return { x: 0, y: 0, width: 1440, height: 900 }
  },
}

