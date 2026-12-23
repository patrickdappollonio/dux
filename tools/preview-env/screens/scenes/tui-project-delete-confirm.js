// The Delete Project dialog: the worktrees that go and those that stay as two
// lists, then what goes with them in red, uncommitted files and commits that no
// other branch holds.
const { spawnSync } = require("child_process")
const fs = require("fs")
const path = require("path")

function run(command, args, options = {}) {
  const result = spawnSync(command, args, { encoding: "utf8", ...options })
  if (result.status !== 0) {
    throw new Error(`${command} ${args.join(" ")}: ${(result.stderr || result.stdout).trim()}`)
  }
  return result.stdout
}

module.exports = async ({ captureText, createAgent, duxHome, palette, repos, sendKeys, sendText, sleep, waitFor }) => {
  const repo = path.join(repos, "demo-api")
  await createAgent(0, "fix-timeouts")
  await createAgent(0, "cache-warmup")
  await createAgent(0, "retry-budget")
  // Where dux made each agent's worktree, as git lists it.
  const worktreeOf = (name) => {
    const listed = run("git", ["-C", repo, "worktree", "list", "--porcelain"])
      .split("\n")
      .filter((line) => line.startsWith("worktree "))
      .map((line) => line.slice("worktree ".length))
    const found = listed.find((at) => path.basename(at) === name)
    if (!found) throw new Error(`no worktree for ${name} in:\n${listed.join("\n")}`)
    return found
  }
  const write = (name, files) => {
    for (const file of files) fs.writeFileSync(path.join(worktreeOf(name), file), "draft\n")
  }
  write("cache-warmup", ["warmup-notes.md", "cache.toml"])
  write("retry-budget", ["budget.rs", "budget-test.rs", "TODO.md"])
  for (const message of ["Cap retries per request", "Share the budget", "Log the budget", "Test the cap"]) {
    run("git", ["-C", worktreeOf("retry-budget"), "commit", "-q", "--allow-empty", "-m", message])
  }
  // A worktree the person made, which an agent runs in and the delete keeps.
  const mine = path.join(repos, "demo-api-hotfix")
  run("git", ["-C", repo, "worktree", "add", "-q", "-b", "api-hotfix", mine])
  run("dux", ["agents", "add", "--project", "demo-api", "--from-worktree", mine, "--name", "api-hotfix", "--yes"], {
    env: { ...process.env, DUX_HOME: duxHome },
  })
  await waitFor("api-hotfix", 30000)
  await sleep(1000)

  await palette("delete-project")
  await sleep(1500)
  // The command acts on the selected agent's project, or asks which one first.
  if (!captureText().includes("Delete Project")) {
    sendKeys("/")
    await sleep(300)
    sendText("demo-api")
    await sleep(600)
    sendKeys("Enter")
  }
  await waitFor("Delete Project", 15000)
  await waitFor("commits in", 20000)
  await waitFor("Kept:", 5000)
  await sleep(1000)
}

module.exports.expectText = ["Delete Project", "Deleted:", "Kept:", "commits in"]

module.exports.file = "tui-project-delete-confirm.png"
module.exports.cols = 140
module.exports.rows = 44
module.exports.theme = "dux_dark"
module.exports.fixture = "steady"
