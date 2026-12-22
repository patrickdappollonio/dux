// The sidebar with one agent waiting on you and one whose last turn failed,
// among agents that are working and agents that are idle.
const {
  ATTENTION_AGENT,
  ATTENTION_WORD,
  armAttention,
  boxOf,
  clearToasts,
  expectRows,
  expectStateWord,
  goto,
  sleep,
} = require("../lib.js")

// Needs you first, the failure under it, then the working agents and the idle
// ones, each group in the pinned order.
const ROWS = [
  "review-billing",
  "polish-onboarding",
  "refactor-cache",
  "add-rate-limits",
  "design-notes",
  "fix-login-redirect",
]

module.exports = {
  file: "attention-sidebar-failed.png",
  viewport: "desktop",
  staging: "failed",
  async shoot(page) {
    // Re-armed for the reason attention-sidebar.js gives: looking at the agent
    // is what clears its flag, and the staging may have run before another scene.
    await armAttention()
    // No agent is selected: opening one paints a selection and calms the very
    // indicators this shot is about.
    await goto(page, "")
    await sleep(1500)
    await clearToasts(page)
    await expectRows(page, ROWS)
    await expectStateWord(page, ATTENTION_AGENT, ATTENTION_WORD)
    await expectStateWord(page, "polish-onboarding", "Failed")
    await expectStateWord(page, "refactor-cache", "Working")
    await expectStateWord(page, "fix-login-redirect", "Idle")
    const side = await boxOf(page, ["[data-slot=sidebar], aside, nav"])
    const rows = await boxOf(page, ['[aria-label="Session actions"]'])
    return {
      x: 0,
      y: 0,
      width: Math.round(side.width),
      height: Math.min(900, Math.round(rows.y + rows.height + 26)),
    }
  },
}
