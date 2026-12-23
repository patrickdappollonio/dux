const fs = require("fs")
const path = require("path")
const { spawnSync } = require("child_process")

const cols = readInteger("DUX_TUI_COLS", 160, 80)
const rows = readInteger("DUX_TUI_ROWS", 45, 24)
const theme = process.env.DUX_TUI_THEME || "catppuccin-mocha"
const outputStem = process.env.DUX_TUI_OUTPUT_STEM || "tui"
const journeyPath = "/journey.js"
const socket = `dux-shot-${process.pid}`
const session = "capture"
const duxHome = process.env.DUX_HOME || "/capture/dux"
const repos = "/capture/repos"
const output = "/output"

if (!/^[a-zA-Z0-9._-]+$/.test(outputStem)) fail(`invalid output stem: ${outputStem}`, 64)
if (!fs.existsSync(journeyPath)) fail("the journey script is not mounted at /journey.js", 64)

const journey = require(journeyPath)
if (typeof journey !== "function") fail("journey.js must export an async function", 64)
const fixture = journey.fixture || "steady"
// An optional last word on the seeded config, for a setting no dialog can reach.
const patchConfig = journey.config || ((text) => text)
// What runs in the captured terminal: the terminal UI, `dux server`, or a plain
// shell for a journey that types a dux command and shoots what it prints.
const launch = journey.launch || "tui"
if (!["tui", "server", "shell"].includes(launch)) {
  fail(`journey.launch must be "tui", "server" or "shell", not ${launch}`, 64)
}
// The shell user's home. A dux command there finds its config under the platform
// default, so its output names a path a reader has.
const shellHome = "/home/you"
// An optional stand-in for the Tailscale CLI; see standInTailscale below.
const tailscale = journey.tailscale || null
// Whether the journey shows GitHub: the integration stays on and the fixtures' gh
// answers from its table. Origin is pointed at GitHub after the agents exist.
const github = journey.github === true
// Not under /capture: that is a tmpfs, which Docker mounts noexec, so a script
// written there cannot run. The container's own layer is disposable too.
const standInBin = "/opt/dux-stand-in/bin"

function readInteger(name, fallback, minimum) {
  const value = Number(process.env[name] || fallback)
  if (!Number.isInteger(value) || value < minimum) fail(`${name} must be an integer of at least ${minimum}`, 64)
  return value
}

function fail(message, code = 1) {
  console.error(message)
  process.exit(code)
}

function run(command, args, options = {}) {
  const result = spawnSync(command, args, { encoding: "utf8", ...options })
  if (result.status !== 0) {
    const detail = result.stderr || result.stdout || `${command} exited ${result.status}`
    throw new Error(detail.trim())
  }
  return result.stdout
}

function git(cwd, ...args) {
  return run("git", args, {
    cwd,
    env: {
      ...process.env,
      GIT_AUTHOR_DATE: "2026-01-15T12:00:00Z",
      GIT_COMMITTER_DATE: "2026-01-15T12:00:00Z",
    },
  })
}

function seedRepo(repo) {
  fs.mkdirSync(path.join(repo, "src"), { recursive: true })
  fs.mkdirSync(path.join(repo, "tests"), { recursive: true })
  git(repo, "init", "-q", "-b", "main")
  git(repo, "config", "user.name", "Dux Preview")
  git(repo, "config", "user.email", "preview@dux.local")
  fs.writeFileSync(path.join(repo, "README.md"), `# ${path.basename(repo)}\n\nA deterministic Dux preview project.\n`)
  fs.writeFileSync(path.join(repo, "src/client.rs"), "pub fn request() -> Result<(), String> { Ok(()) }\n")
  fs.writeFileSync(path.join(repo, "tests/client.rs"), "#[test]\nfn request_succeeds() { assert!(true); }\n")
  git(repo, "add", "-A")
  git(repo, "commit", "-qm", "Seed preview project")
}

function seedState() {
  fs.mkdirSync(duxHome, { recursive: true })
  fs.mkdirSync(repos, { recursive: true })
  fs.mkdirSync(output, { recursive: true })
  seedRepo(path.join(repos, "demo-api"))
  seedRepo(path.join(repos, "demo-web"))
  fs.writeFileSync(path.join(repos, "demo-api/src/retry.rs"), "pub fn retry_limit() -> usize {\n    3\n}\n")
  fs.appendFileSync(path.join(repos, "demo-api/README.md"), "\nDocument the retry behavior.\n")
  fs.writeFileSync(path.join(repos, "demo-web/src/status.ts"), 'export const status = "ready"\n')

  run("dux", ["config", "regenerate", "--yes"], { env: { ...process.env, DUX_HOME: duxHome } })
  const configPath = path.join(duxHome, "config.toml")
  let config = fs.readFileSync(configPath, "utf8")
  config = config
    .replace(/^provider = .*$/m, 'provider = "fake"')
    .replace(/^disable_automated_welcome_screen = false$/m, "disable_automated_welcome_screen = true")
    .replace(/^disable_release_notes = false$/m, "disable_release_notes = true")
    .replace(/^github_integration = true$/m, `github_integration = ${github}`)
    .replace(/^theme = .*$/m, `theme = "${theme}"`)
  config += `
[providers.fake]
command = "/usr/local/bin/fake-agent"
args = []
`
  fs.writeFileSync(configPath, withFixture(patchConfig(config), fixture))
}

// Put the screenshot fixtures' stand-in gh on the PATH dux is started with.
function standInGitHub() {
  if (!github) return
  fs.mkdirSync(standInBin, { recursive: true })
  fs.copyFileSync("/fixtures/gh", path.join(standInBin, "gh"))
  fs.chmodSync(path.join(standInBin, "gh"), 0o755)
}

// The config text with its `[env]` table holding the fixture. A variable in dux's own
// environment would not do: `[agent_environment]` holds it back from the agent's CLI.
const withFixture = (text, name) =>
  `${text.replace(/\n\[env\][\s\S]*?(?=\n\[|$)/, "")}\n[env]\nDUX_FAKE_FIXTURE = "${name}"\n`

// The fixture the fake provider reads is the global `[env]` table, so rewriting
// it and reloading changes what the next agent is born as.
async function setFixture(name) {
  const configPath = path.join(duxHome, "config.toml")
  fs.writeFileSync(configPath, withFixture(fs.readFileSync(configPath, "utf8"), name))
  await palette("reload-config")
  // Status infos are queued and each holds the line for its window, so the
  // confirmation can sit behind several earlier ones.
  await waitFor("Configuration reloaded", 60000)
}

// Seed a worktree dux made that no agent holds, with something uncommitted, for the
// manager's removable row: an agent created and then deleted keeping its worktree,
// which leaves dux's record that it made the worktree.
async function seedLooseWorktree(project, name) {
  const env = { ...process.env, DUX_HOME: duxHome }
  run("dux", ["agents", "add", "--project", project, "--name", name, "--yes"], { env })
  await waitFor(name, 30000)
  const at = run("dux", ["agents", "show", name], { env })
    .split("\n")
    .find((line) => line.startsWith("worktree_path: "))
    ?.slice("worktree_path: ".length)
  if (!at) throw new Error(`dux agents show ${name} names no worktree`)
  run("dux", ["agents", "rm", name, "--yes"], { env })
  fs.appendFileSync(path.join(at, "README.md"), "\nA note left in this worktree.\n")
}

// Put a stand-in `tailscale` on dux's PATH answering the three questions dux asks,
// and give loopback the reported address so the listener binds; NET_ADMIN is needed.
function standInTailscale() {
  if (!tailscale) return
  const { ip, status, serve } = tailscale
  if (!ip || !status || !serve) fail("journey.tailscale needs ip, status and serve", 64)
  const dir = "/capture/tailscale"
  fs.mkdirSync(dir, { recursive: true })
  fs.mkdirSync(standInBin, { recursive: true })
  fs.writeFileSync(path.join(dir, "status.json"), status)
  fs.writeFileSync(path.join(dir, "serve.json"), serve)
  const script = path.join(standInBin, "tailscale")
  fs.writeFileSync(
    script,
    `#!/bin/sh
case "$*" in
  "ip") echo ${ip} ;;
  "status --json --peers=false") cat ${dir}/status.json ;;
  "serve status --json") cat ${dir}/serve.json ;;
  *) echo "the stand-in tailscale only answers what dux asks" >&2; exit 1 ;;
esac
`,
  )
  fs.chmodSync(script, 0o755)
  run("ip", ["addr", "add", `${ip}/32`, "dev", "lo"])
}

function tmux(...args) {
  return run("tmux", ["-L", socket, ...args])
}

function captureText() {
  return tmux("capture-pane", "-p", "-N", "-t", `${session}:0.0`)
}

function sleep(milliseconds) {
  return new Promise((resolve) => setTimeout(resolve, milliseconds))
}

// Whether the screen says `needle`, folding runs of spaces on both sides: a chip
// pads a name by a cell each side, and only spaces are folded, never line breaks.
function screenSays(text, needle) {
  const fold = (value) => value.replace(/ {2,}/g, " ")
  return fold(text).includes(fold(needle))
}

async function waitFor(needle, timeoutMs = 10000) {
  const deadline = Date.now() + timeoutMs
  while (Date.now() < deadline) {
    if (screenSays(captureText(), needle)) return
    await sleep(100)
  }
  throw new Error(`timed out waiting for ${JSON.stringify(needle)}\n\n${captureText()}`)
}

// Wait until a predicate over the whole screen holds; `what` names it in the
// timeout message.
async function waitUntil(predicate, what, timeoutMs = 10000) {
  const deadline = Date.now() + timeoutMs
  while (Date.now() < deadline) {
    if (predicate(captureText())) return
    await sleep(100)
  }
  throw new Error(`timed out waiting for ${what}\n\n${captureText()}`)
}

function sendKeys(...keys) {
  tmux("send-keys", "-t", `${session}:0.0`, ...keys)
}

function sendText(text) {
  tmux("send-keys", "-t", `${session}:0.0`, "-l", text)
}

async function addProject(absolutePath, label) {
  await focusSidebar()
  sendKeys("a")
  // The folder browser's title names the directory it opened on as a chip, so this
  // proves an absolute path is shown without pinning which one.
  await waitFor("Add Project: /")
  await browseTo(absolutePath)
  // A repository on a branch that is not its default, a worktree's included, asks
  // first; its second button adds the project all the same.
  await waitUntil(
    (text) => screenSays(text, `Added project ${label} to workspace`) || text.includes("Add Anyway"),
    `the project ${label} to be added or to ask about its branch`,
    20000,
  )
  if (captureText().includes("Add Anyway")) sendKeys("Tab", "Enter")
  // The status line holds each earlier message for its window first.
  await waitFor(`Added project ${label} to workspace`, 60000)
}

// Open the command palette, type one command's exact name, and run it; every
// journey that reaches a screen with no key of its own goes through here.
async function palette(command) {
  sendKeys("C-p")
  await waitFor("Command Palette")
  sendText(command)
  // The typed text lands a frame before the list filters, so settle first, confirm
  // the match is on the list, then run it.
  await sleep(800)
  await waitFor(command)
  sendKeys("Enter")
  await sleep(800)
}

// Put focus on the agent pane without engaging it, where the pane's chords are
// answered and Enter still means typing; only the center pane's footer offers Reconnect.
async function focusPane() {
  for (let i = 0; i < 4; i++) {
    if (captureText().includes("Reconnect")) return
    sendKeys("Tab")
    await sleep(500)
  }
  throw new Error(`the agent pane never took focus\n\n${captureText()}`)
}

// Add one provider tab and wait for the new tab's ordinal; the sidebar's tab count
// is not on screen at every grid, and focus returns to the sidebar.
async function addTab(expectedCount) {
  await palette("new-agent-tab")
  await waitFor("New Tab Provider", 15000)
  sendKeys("Enter")
  // The strip shares a row with the sidebar title; the slice after its right
  // corner keeps the sidebar's own digits out of the match.
  const newTab = new RegExp(`(^| )${expectedCount}(?: \\S)? +[a-z]`)
  await waitUntil(
    (text) => {
      const row = text.split("\n").find((line) => line.includes("Agents & Terminals")) || ""
      return newTab.test(row.slice(row.indexOf("╮") + 1))
    },
    `the tab strip to show tab ${expectedCount}`,
    30000,
  )
  await focusSidebar()
}

// Put focus back on the sidebar: adding a tab leaves the agent pane focused and
// interactive, where the next chord would be typed at the agent.
async function focusSidebar() {
  for (let i = 0; i < 4; i++) {
    if (captureText().includes("Add project")) return
    sendKeys("Tab")
    await sleep(500)
  }
  throw new Error(`the sidebar never took focus\n\n${captureText()}`)
}

// Type an absolute path into the open folder browser; its "go" field starts on the
// last directory, so the existing text is cleared first.
async function browseTo(absolutePath) {
  sendKeys("g")
  await waitFor("go: ")
  sendKeys("Home", ...Array(128).fill("DC"))
  sendText(absolutePath)
  sendKeys("Enter")
}

// Open the folder picker for a standalone agent: the key asks for a name for a
// folder dux creates, and the button under it leads on to the picker.
async function openStandaloneFolderPicker() {
  await waitFor("New standalone agent")
  // The focus key moves from the name past the pet name box to the button.
  sendKeys("Tab", "Tab")
  await waitFor("choose a folder")
  sendKeys("Enter")
  await waitFor("Standalone Agent In")
}

// Create a standalone agent in a plain folder; an empty name means the folder's
// own name and the default provider stays.
async function createStandaloneAgent(absolutePath, label) {
  fs.mkdirSync(absolutePath, { recursive: true })
  await focusSidebar()
  sendKeys("s")
  await openStandaloneFolderPicker()
  // With projects in the workspace the picker opens on its project list, so the
  // folder browser is one focus key away.
  if (captureText().includes("Start In A Project's Folder")) {
    sendKeys("Tab")
    await waitFor("run agent here")
  }
  await browseTo(absolutePath)
  await waitFor("Name standalone agent", 20000)
  sendKeys("Enter")
  // The provider question opens on the global default; confirming it keeps that.
  await waitFor("New Standalone Agent Provider", 20000)
  sendKeys("Enter")
  await waitFor(`Created standalone agent ${label} running`, 60000)
  await sleep(600)
}

// The projects the driver adds before every journey, in order; a journey's project
// index means this list, never the chooser's rows.
const PROJECTS = ["demo-api", "demo-web"]

async function createAgent(projectIndex, name) {
  const project = PROJECTS[projectIndex]
  if (!project) throw new Error(`no project at index ${projectIndex}; the driver adds ${PROJECTS.join(", ")}`)
  // Creating an agent leaves the center pane focused, so a second creation's
  // key would land on a pane that has no binding for it.
  await focusSidebar()
  sendKeys("n")
  await waitFor("New agent in project")
  // Picked by name through the chooser's own search, not by counting rows: the
  // selected project is the app's call, and the full name leaves exactly one row.
  sendKeys("/")
  await sleep(300)
  sendText(project)
  await sleep(600)
  sendKeys("Enter")
  await waitFor("Name New Agent", 20000)
  sendText(name)
  sendKeys("Enter")
  // Wait for creation to finish, not just the row: dux focuses the new agent's pane
  // then, so a journey that carried on would lose its next keys. An early exit ends the wait.
  await waitUntil(
    (text) =>
      (screenSays(text, `agent: ${name}`) && text.includes("Reconnect")) ||
      screenSays(text, 'Press "r" to relaunch'),
    `the agent ${name} to finish being created`,
    60000,
  )
  await sleep(600)
  // dux leaves the new agent's pane focused and interactive, so every journey ends
  // on the sidebar where the next key is a dux key.
  await focusSidebar()
}

// Select an agent by name rather than row: the sidebar's sort decides the row, so
// the header crumb is what the list is walked against.
async function selectAgent(name, maxRows = 24) {
  await focusSidebar()
  sendKeys(...Array(maxRows).fill("Up"))
  await sleep(600)
  for (let i = 0; i < maxRows; i++) {
    if (screenSays(captureText(), `agent: ${name}`)) return
    sendKeys("Down")
    await sleep(300)
  }
  throw new Error(`never reached the agent ${name}\n\n${captureText()}`)
}

// A recording of the screen while a journey runs, for the home page's tour: the
// styled cells and the cursor, sampled on wall-clock time, kept only when they change.
const recording = { frames: [], timer: null, startedAt: 0, poster: null }

function sampleScreen() {
  const target = `${session}:0.0`
  const out = run("tmux", [
    "-L", socket,
    "capture-pane", "-p", "-e", "-N", "-t", target, ";",
    "display-message", "-p", "-t", target, "#{cursor_x} #{cursor_y} #{cursor_flag}",
  ])
  const lines = out.replace(/\n$/, "").split("\n")
  const [x, y, shown] = lines.pop().split(" ").map(Number)
  const ansi = lines.join("\n")
  const cursor = shown ? [x, y] : null
  const last = recording.frames[recording.frames.length - 1]
  if (last && last.ansi === ansi && JSON.stringify(last.cursor) === JSON.stringify(cursor)) return
  recording.frames.push({ t: Date.now() - recording.startedAt, ansi, cursor })
}

function startRecording(intervalMs = 40) {
  if (recording.timer) throw new Error("the recording has already started")
  recording.startedAt = Date.now()
  sampleScreen()
  recording.timer = setInterval(sampleScreen, intervalMs)
}

function stopRecording() {
  if (!recording.timer) throw new Error("the recording was never started")
  clearInterval(recording.timer)
  recording.timer = null
  sampleScreen()
}

// The frame on screen now is the tour's still: what the page shows before it plays.
function markPoster() {
  if (!recording.timer) throw new Error("the poster can only be marked while recording")
  sampleScreen()
  recording.poster = recording.frames.length - 1
}

async function main() {
  seedState()
  standInTailscale()
  standInGitHub()
  const searchPath = tailscale || github ? `${standInBin}:${process.env.PATH}` : process.env.PATH
  if (launch === "shell") {
    // The seeded state, reached through the home's default config directory.
    fs.mkdirSync(path.join(shellHome, ".config"), { recursive: true })
    fs.symlinkSync(duxHome, path.join(shellHome, ".config", "dux"))
  }
  const command = { tui: "dux", server: "dux server", shell: "bash --noprofile --norc -i" }[launch]
  const environment =
    launch === "shell"
      ? `env -u DUX_HOME HOME='${shellHome}' PS1='$ ' PATH='${searchPath}' TERM=xterm-256color COLORTERM=truecolor`
      : `env DUX_HOME='${duxHome}' DUX_FAKE_FIXTURE='${fixture}' PATH='${searchPath}' TERM=xterm-256color COLORTERM=truecolor`
  tmux(
    "new-session", "-d", "-c", launch === "shell" ? shellHome : "/",
    "-x", String(cols), "-y", String(rows), "-s", session,
    `${environment} ${command}`,
  )
  if (launch === "tui") {
    await waitFor("Press a to add a project")
    await addProject("/capture/repos/demo-api", "demo-api")
    await addProject("/capture/repos/demo-web", "demo-web")
  }
  await journey({
    addProject,
    addTab,
    captureText,
    createAgent,
    createStandaloneAgent,
    duxHome,
    openStandaloneFolderPicker,
    focusPane,
    focusSidebar,
    palette,
    repos,
    seedLooseWorktree,
    selectAgent,
    sendKeys,
    sendText,
    setFixture,
    sleep,
    startRecording,
    stopRecording,
    markPoster,
    waitFor,
    waitUntil,
  })
  await sleep(Number(process.env.DUX_TUI_SETTLE_MS || 400))

  const ansi = tmux("capture-pane", "-p", "-e", "-N", "-t", `${session}:0.0`)
  const text = captureText()
  const capturedRows = text.endsWith("\n") ? text.slice(0, -1).split("\n").length : text.split("\n").length
  if (capturedRows !== rows) throw new Error(`captured ${capturedRows} rows; expected ${rows}`)


  if (recording.timer) throw new Error("the journey ended without stopping its recording")
  if (recording.frames.length) {
    if (recording.poster === null) throw new Error("a recording needs a poster: call markPoster")
    fs.writeFileSync(path.join(output, `${outputStem}.frames.json`), JSON.stringify({
      columns: cols,
      rows,
      theme,
      poster: recording.poster,
      frames: recording.frames,
    }))
  }

  fs.writeFileSync(path.join(output, `${outputStem}.ansi`), ansi)
  fs.writeFileSync(path.join(output, `${outputStem}.txt`), text)
  fs.writeFileSync(path.join(output, `${outputStem}.json`), `${JSON.stringify({
    journey: process.env.DUX_TUI_JOURNEY_NAME || path.basename(journeyPath),
    columns: cols,
    rows,
    theme,
    revision: process.env.DUX_PREVIEW_REVISION || "unknown",
    fixture,
  }, null, 2)}\n`)
}

main()
  .catch((error) => {
    console.error(error.stack || String(error))
    try { console.error(`\nFinal terminal grid:\n${captureText()}`) } catch {}
    process.exitCode = 1
  })
  .finally(() => {
    spawnSync("tmux", ["-L", socket, "kill-server"], { stdio: "ignore" })
  })
