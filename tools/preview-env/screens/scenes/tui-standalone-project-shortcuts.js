// The standalone agent picker: the project chooser with its keys over the folder
// explorer, one project greyed out because a standalone agent already works there.
module.exports = async ({
  createStandaloneAgent,
  focusSidebar,
  openStandaloneFolderPicker,
  palette,
  repos,
  sleep,
  waitFor,
}) => {
  await createStandaloneAgent(`${repos}/demo-web`, "demo-web")
  // dux focuses the new agent's pane, where a chord would be typed at the agent.
  await focusSidebar()
  await palette("new-standalone-agent")
  await openStandaloneFolderPicker()
  await waitFor("Start In A Project's Folder", 15000)
  // The rows are read off the disk in the background and land a moment after the picker opens.
  await waitFor("already has a standalone agent", 15000)
  await sleep(800)
}

module.exports.expectText = [
  "Start In A Project's Folder",
  "not its environment variables or startup command",
  "demo-api",
  "already has a standalone agent",
  "Standalone Agent In",
]

module.exports.file = "tui-standalone-project-shortcuts.png"
module.exports.cols = 160
module.exports.rows = 36
module.exports.theme = "dux_dark"
module.exports.fixture = "steady"
