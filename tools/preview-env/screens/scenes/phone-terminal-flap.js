// A phone pane screen: the header keeps navigation, identity and the PR chip,
// and the pane's actions hang off the band as a flap, the agent/terminals
// switch among them because the agent has a terminal of its own.
const {
  PHONE,
  clearToasts,
  expectNoCover,
  expectPanePainted,
  expectVisible,
  expectVisibleText,
  openPhoneAgent,
} = require("../lib.js")

module.exports = {
  file: "phone-terminal-flap.png",
  viewport: "phone",
  async shoot(page, { after }) {
    await openPhoneAgent(page, after)
    await clearToasts(page)
    // The flap the caption is about, the identity the slim header keeps, and a
    // terminal underneath that came up.
    await expectNoCover(page)
    await expectPanePainted(page)
    await expectVisible(page, '[data-testid="mobile-action-flap"]', "the pane's action flap")
    await expectVisible(page, '[aria-label^="Show terminals (1)"]', "the switch to the terminals")
    await expectVisibleText(page, "fix-login-redirect", { what: "the agent the header names" })
    return { x: 0, y: 0, ...PHONE }
  },
}

