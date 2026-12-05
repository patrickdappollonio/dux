// The sidebar search in the terminal UI: the matched row grows a line saying why,
// with the matched characters lit; the workspace is inline because only this file is mounted.
const { execFileSync } = require("child_process")

module.exports = async ({
  createAgent,
  duxHome,
  focusSidebar,
  palette,
  repos,
  sendKeys,
  sendText,
  sleep,
  waitFor,
}) => {
  const git = (cwd, ...args) => execFileSync("git", args, { cwd, stdio: "pipe" })
  // The origin goes in before any agent, so dux reads each agent's own
  // repository when it creates the agent.
  git(`${repos}/demo-api`, "remote", "add", "origin", "https://github.com/acme/demo-api.git")
  await createAgent(0, "fix-login-redirect")
  const worktree = `${duxHome}/worktrees/demo-api/fix-login-redirect`
  git(worktree, "checkout", "-q", "-b", "login-session-cookie")
  git(worktree, "checkout", "-q", "fix-login-redirect")
  await palette("pull-requests")
  await waitFor(" Pull Requests ")
  sendKeys("a")
  await waitFor("Attach Pull Request")
  sendText("acme/infra#77")
  sendKeys("Enter")
  // Attaching closes the picker; the sync finds the other two on its next poll,
  // which the config below shortens.
  await waitFor("1/3", 120000)
  await createAgent(0, "polish-onboarding")

  await focusSidebar()
  sendKeys("/")
  await sleep(800)
  sendText("#77")
  await waitFor("/ #77", 10000)
  await sleep(1500)
}

// The config below widens the pane so the surviving row's reason line is not cut.
module.exports.expectText = ["/ #77", "fix-login-redirect", "Pull request #77 from acme/infra"]

module.exports.github = true
module.exports.config = (text) =>
  text
    .replace(/^pr_poll_interval_seconds = .*$/m, "pr_poll_interval_seconds = 30")
    .replace(/^left_width_pct = .*$/m, "left_width_pct = 30")
module.exports.file = "tui-sidebar-search-pull-request.png"
module.exports.cols = 160
module.exports.rows = 45
module.exports.theme = "dux_dark"
module.exports.crop = "sidebar"
module.exports.fixture = "steady"
