// The terminal UI half of the introduction's pair: six agents, three working and
// one living in a plain folder.
module.exports = async ({
  createAgent,
  createStandaloneAgent,
  selectAgent,
  setFixture,
  sleep,
}) => {
  // Idle first, working second: the sidebar floats working agents to the top, so
  // the three working agents read at the top, as in the browser shot.
  await createAgent(0, "review-billing")
  await createAgent(0, "polish-onboarding")
  await createStandaloneAgent("/root/design-notes", "design-notes")

  await setFixture("working")
  await createAgent(0, "refactor-cache")
  await createAgent(0, "add-rate-limits")
  await createAgent(0, "fix-login-redirect")

  // The shot is of the agent whose pane is streaming, picked by name; its row is
  // the sidebar's sort to decide.
  await selectAgent("add-rate-limits")
  // The pane is a live stream, so this is how many test batches end up on it.
  await sleep(6000)
}

module.exports.expectText = [
  "review-billing",
  "polish-onboarding",
  "design-notes",
  "refactor-cache",
  "add-rate-limits",
  "fix-login-redirect",
]

module.exports.file = "tui-two-front-ends.png"
module.exports.cols = 160
module.exports.rows = 45
module.exports.theme = "dux_dark"
module.exports.fixture = "steady"
