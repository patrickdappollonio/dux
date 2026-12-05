// The three-pane desktop workspace: the sidebar, a working agent's terminal,
// and its changed files.
const {
  pinBannerTop,
  SIDEBAR_ORDER,
  agents,
  clearToasts,
  DESKTOP,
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
    await pinBannerTop()
    const by = await agents()
    // A fixture that has been streaming for minutes fills the pane with test
    // batches; five seconds is a session that just came up.
    await freshen(by["fix-login-redirect"].id, 5)
    await goto(page, `#/agent/${by["fix-login-redirect"].id}`)
    await takeOver(page)
    await sleep(2500)
    await clearToasts(page)
    // All three panes the caption names: the sidebar rows, a terminal with a
    // session, and the state word that says the agent is working.
    await expectNoCover(page)
    await expectPanePainted(page)
    await expectRows(page, SIDEBAR_ORDER)
    await expectStateWord(page, "fix-login-redirect", "Working")
    return { x: 0, y: 0, ...DESKTOP }
  },
}

