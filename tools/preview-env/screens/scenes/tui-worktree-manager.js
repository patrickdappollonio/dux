// The worktree manager: one worktree no agent holds, above the two that are
// held and therefore cannot be removed here.
module.exports = async ({ createAgent, palette, seedLooseWorktree, sendKeys, sendText, sleep, waitFor }) => {
  await createAgent(0, "retry-budget")
  await createAgent(0, "cache-warmup")
  // A worktree no agent holds, the only kind this dialog can remove, made with git
  // directly because dux leaves one behind only by deleting an agent and keeping it.
  seedLooseWorktree("demo-api", "docs-pass")
  await palette("manage-worktrees")
  // The command asks which project first; demo-api is searched by name rather than
  // trusted to be the row the chooser opens on, which is the app's call.
  await waitFor("Manage worktrees in project", 15000)
  sendKeys("/")
  await sleep(300)
  sendText("demo-api")
  await sleep(600)
  sendKeys("Enter")
  await waitFor("Manage Worktrees", 15000)
  await sleep(1200)
}

module.exports.expectText = ["Manage Worktrees", "docs-pass", "retry-budget", "cache-warmup"]

module.exports.file = "tui-worktree-manager.png"
module.exports.cols = 140
module.exports.rows = 40
module.exports.theme = "dux_dark"
module.exports.fixture = "steady"
