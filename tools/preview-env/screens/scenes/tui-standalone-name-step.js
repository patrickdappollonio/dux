// The first step of a standalone agent: only a name, with dux creating the
// folder, and the way through to an existing folder or project underneath.
module.exports = async ({ sendKeys, sleep, waitFor }) => {
  sendKeys("s")
  await waitFor("New standalone agent")
  await sleep(1000)
}

module.exports.expectText = [
  "New standalone agent",
  "Use randomized pet name",
  "Use an existing folder or project",
]

module.exports.file = "tui-standalone-name-step.png"
module.exports.cols = 160
module.exports.rows = 30
module.exports.theme = "dux_dark"
module.exports.fixture = "steady"
