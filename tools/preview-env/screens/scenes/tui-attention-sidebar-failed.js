// One agent waiting on you and one whose last turn failed, among one that is
// working and one that is idle. The bell and the failure are both reported
// after the selection settles elsewhere, because looking at an agent's pane
// clears what it reports.
module.exports = async ({ createAgent, selectAgent, setFixture, sleep, waitFor }) => {
  await createAgent(0, "cache-warmup")
  await setFixture("working")
  await createAgent(0, "retry-tests")
  await setFixture("attention-delayed")
  await createAgent(1, "review-retry-policy")
  await setFixture("failed-delayed")
  await createAgent(1, "retry-budget")
  await selectAgent("cache-warmup")
  await waitFor("Needs you", 40000)
  await waitFor("Failed", 40000)
  await sleep(1200)
}

module.exports.expectText = [
  "Needs you",
  "Failed",
  "Working",
  "Idle",
  "review-retry-policy",
  "retry-budget",
  "retry-tests",
  "cache-warmup",
]

module.exports.file = "tui-attention-sidebar-failed.png"
module.exports.cols = 160
module.exports.rows = 45
module.exports.theme = "dux_dark"
module.exports.crop = "sidebar"
module.exports.fixture = "steady"
