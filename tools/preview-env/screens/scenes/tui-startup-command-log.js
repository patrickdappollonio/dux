// The startup command log viewer: one run beside what it printed. The run's
// timestamp is the clock's, so its file name and date change on every reshoot.
const fs = require("fs")
const path = require("path")

const STARTUP_COMMAND = [
  'echo "Installing dependencies for $DUX_AGENT_BRANCH"',
  "ls -1 src",
  'echo "Worktree ready at $DUX_WORKTREE_PATH"',
].join("\n")

module.exports = async ({ createAgent, duxHome, palette, sendKeys, sleep, waitFor }) => {
  // Written into the project's config rather than typed into the dialog; the
  // driver added the project entries through the UI before the journey started.
  const configPath = path.join(duxHome, "config.toml")
  const config = fs.readFileSync(configPath, "utf8")
  const marker = 'path = "/capture/repos/demo-api"'
  if (!config.includes(marker)) throw new Error("demo-api is not in the config yet")
  // JSON.stringify is a valid TOML basic string here: it escapes the command's
  // double quotes and turns the newlines into the \n a basic string reads back.
  fs.writeFileSync(
    configPath,
    config.replace(marker, `${marker}\nstartup_command = ${JSON.stringify(STARTUP_COMMAND)}`),
  )
  await palette("reload-config")
  await sleep(1000)

  await createAgent(0, "retry-budget")
  await palette("read-startup-command-logs")
  await waitFor("Startup Command Logs", 15000)
  await sleep(800)
  // The viewer opens on the run's metadata, so this focuses the output and scrolls
  // to the stdout section the caption is about.
  sendKeys("Tab")
  await sleep(400)
  sendKeys("PageDown")
  await waitFor("--- stdout ---", 10000)
  await sleep(800)
}

module.exports.expectText = ["Startup Command Logs", "--- stdout ---", "Worktree ready at"]

module.exports.file = "tui-startup-command-log.png"
module.exports.cols = 160
module.exports.rows = 30
module.exports.theme = "dux_dark"
module.exports.fixture = "steady"
