// The terminal UI's worktree picker for a new agent: a worktree the person made
// with git, labelled as theirs, beside one dux made that no agent holds, above
// the one an agent already works in and one whose folder is gone.
const { spawnSync } = require("child_process")

module.exports = async ({ createAgent, palette, repos, seedLooseWorktree, sendKeys, sendText, sleep, waitFor }) => {
  await createAgent(0, "cache-warmup")
  // A worktree dux made that no agent holds, made with git directly because dux
  // leaves one behind only by deleting an agent and keeping it.
  seedLooseWorktree("demo-api", "docs-pass")
  // The person's own worktree, outside dux's worktrees folder.
  const made = spawnSync(
    "git",
    ["worktree", "add", "-q", "-b", "retry-budget", "/capture/work/retry-budget", "HEAD"],
    { cwd: `${repos}/demo-api`, encoding: "utf8" },
  )
  if (made.status !== 0) throw new Error(`git worktree add failed: ${made.stderr || made.status}`)
  // A worktree no agent holds whose folder is gone, which no agent can start in.
  const gone = spawnSync(
    "sh",
    ["-c", "git worktree add -q -b old-spike /capture/work/old-spike HEAD && rm -rf /capture/work/old-spike"],
    { cwd: `${repos}/demo-api`, encoding: "utf8" },
  )
  if (gone.status !== 0) throw new Error(`the gone worktree failed: ${gone.stderr || gone.status}`)
  await palette("new-agent-from-worktree")
  await waitFor("New agent from worktree", 15000)
  sendKeys("/")
  await sleep(300)
  sendText("demo-api")
  await sleep(600)
  sendKeys("Enter")
  await waitFor("New Agent From Worktree", 15000)
  await waitFor("retry-budget", 15000)
  await sleep(1200)
}

module.exports.expectText = ["New Agent From Worktree", "Available Worktrees", "retry-budget", "external", "docs-pass", "managed", "Already Has Agent", "cache-warmup", "Unavailable", "old-spike", "Project Checkout"]

module.exports.file = "tui-new-agent-from-worktree.png"
module.exports.cols = 140
module.exports.rows = 40
module.exports.theme = "dux_dark"
module.exports.fixture = "steady"
