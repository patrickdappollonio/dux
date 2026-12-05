// The tab strip over an agent's terminal: three numbered tabs of one provider,
// the last one added highlighted because adding a tab puts it on screen.

module.exports = async (env) => {
  const { addTab, createAgent, sleep } = env
  await createAgent(0, "retry-budget")
  await addTab(2)
  await addTab(3)
  await sleep(1200)
}

module.exports.expectText = ["retry-budget", "fake"]

module.exports.file = "tui-tabs-strip-ordinals.png"
module.exports.cols = 120
module.exports.rows = 36
module.exports.theme = "dux_dark"
module.exports.fixture = "steady"
