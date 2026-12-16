// The standalone agent picker: the project chooser with its keys over the folder
// explorer, one project greyed out because a managed agent's working copy is its folder.
module.exports = async ({
  addProject,
  createAgent,
  duxHome,
  focusSidebar,
  openStandaloneFolderPicker,
  palette,
  sleep,
  waitFor,
}) => {
  await createAgent(0, "fix-login-redirect")
  await addProject(`${duxHome}/worktrees/demo-api/fix-login-redirect`, "fix-login-redirect")
  // dux focuses the new agent's pane, where a chord would be typed at the agent.
  await focusSidebar()
  await palette("new-standalone-agent")
  await openStandaloneFolderPicker()
  await waitFor("Start In A Project's Folder", 15000)
  // The rows are read off the disk in the background and land a moment after the picker opens.
  await waitFor("already has an agent", 15000)
  await sleep(800)
}

module.exports.expectText = [
  "Start In A Project's Folder",
  "not its environment variables or startup command",
  "demo-api",
  "already has an agent",
  "Standalone Agent In",
]

module.exports.file = "tui-standalone-project-shortcuts.png"
module.exports.cols = 160
module.exports.rows = 36
module.exports.theme = "dux_dark"
module.exports.fixture = "steady"
