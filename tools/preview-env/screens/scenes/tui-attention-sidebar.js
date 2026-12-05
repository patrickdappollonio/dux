// One agent waiting on you among two that are idle. The bell is rung after the
// selection settles elsewhere, because looking at an agent's pane clears its flag.
module.exports = async ({ createAgent, selectAgent, setFixture, sleep, waitFor }) => {
  await createAgent(0, "retry-budget")
  await createAgent(0, "cache-warmup")
  // The fake provider reads its fixture from the global environment, so the next
  // agent comes up on the one that rings the bell.
  await setFixture("attention-delayed")
  await createAgent(1, "review-retry-policy")
  // Picked by name, not by counting rows: needs-you floats to the top and the
  // order within a group is the sidebar's business rather than a journey's.
  await selectAgent("retry-budget")
  await waitFor("Needs you", 40000)
  await sleep(1200)
}

module.exports.expectText = ["Needs you", "retry-budget", "cache-warmup"]

module.exports.file = "tui-attention-sidebar.png"
module.exports.cols = 160
module.exports.rows = 45
module.exports.theme = "dux_dark"
module.exports.crop = "sidebar"
module.exports.fixture = "steady"
