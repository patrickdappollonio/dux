// The tab strip above an agent's terminal: three tabs of the same provider,
// numbered, with the one on screen highlighted. Adding a tab puts it on
// screen, so the third, the last one added, is the highlighted pill.
// Add one provider tab and wait until the strip shows it. The driver's own addTab
// waits for the old boxed pills, so this waits for the folder-tab label.
async function addProviderTab(n, { palette, waitFor, sendKeys, sleep, focusSidebar, captureText }) {
  await palette("new-agent-tab")
  await waitFor("New Tab Provider", 15000)
  sendKeys("Enter")
  const label = new RegExp("(^| |│)" + n + "(?: \\S)? +[a-z]")
  const end = Date.now() + 30000
  for (;;) {
    const row = captureText().split("\n").find((l) => l.includes("Agents & Terminals")) || ""
    if (label.test(row.slice(row.indexOf("╮") + 1))) break
    if (Date.now() > end) throw new Error("tab " + n + " never showed in the strip\n\n" + captureText())
    await sleep(100)
  }
  await focusSidebar()
}

module.exports = async (env) => {
  const { createAgent, sleep } = env
  const addTab = (n) => addProviderTab(n, env)
  await createAgent(0, "retry-budget")
  await addTab(2)
  await addTab(3)
  await sleep(1200)
}

// The agent the strip belongs to and the provider every pill carries.
module.exports.expectText = ["retry-budget", "fake"]

module.exports.file = "tui-tabs-strip-ordinals.png"
module.exports.cols = 120
module.exports.rows = 36
module.exports.theme = "dux_dark"
module.exports.fixture = "steady"
