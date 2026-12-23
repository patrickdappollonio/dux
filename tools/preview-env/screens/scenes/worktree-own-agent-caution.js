// The worktree manager with a worktree the person made picked: the name box
// filled from its folder and the yellow caution that the agent works in their
// files as they are and that the project's startup command does not run there.
const {
  agents,
  api,
  boxOf,
  clearToasts,
  clickText,
  containerSh,
  expectDialogOpen,
  expectVisible,
  expectVisibleText,
  get,
  goto,
  openLauncherEntry,
  sleep,
  takeOver,
} = require("../lib.js")

// Made with git outside dux's worktrees folder, as a person would; removed
// afterwards with its branch, so no other scene lists it.
const OWN_WORKTREE = "/root/retry-budget"
const OWN_BRANCH = "retry-budget"
// A startup command for the project while the scene runs, so the caution says
// it does not run in the person's worktree; cleared afterwards.
const STARTUP_COMMAND = "make setup"

function addOwnWorktree() {
  containerSh(
    `cd /repos/demo-api
     git worktree list --porcelain | grep -qx 'worktree ${OWN_WORKTREE}' ||
       git worktree add -q -B ${OWN_BRANCH} ${OWN_WORKTREE} HEAD`,
  )
}

function removeOwnWorktree() {
  containerSh(
    `cd /repos/demo-api
     git worktree remove --force ${OWN_WORKTREE} 2>/dev/null || true
     git branch -D ${OWN_BRANCH} 2>/dev/null || true`,
  )
}

async function demoApi() {
  const project = (await get("/api/v1/projects")).find((p) => p.name === "demo-api")
  if (!project) throw new Error("worktree-own-agent-caution: no project demo-api")
  return project
}

// The save lands on a worker after the PATCH answers, so the scene waits for it.
async function setStartupCommand(command) {
  const { id } = await demoApi()
  await api("PATCH", `/api/v1/projects/${id}`, { startup_command: command })
  for (let i = 0; i < 40; i++) {
    if (((await demoApi()).startup_command ?? null) === command) return
    await sleep(250)
  }
  throw new Error(`worktree-own-agent-caution: the startup command never became ${command}`)
}

module.exports = {
  file: "worktree-own-agent-caution.png",
  viewport: "desktop",
  async shoot(page, { after }) {
    after(removeOwnWorktree)
    after(() => setStartupCommand(null))
    addOwnWorktree()
    await setStartupCommand(STARTUP_COMMAND)
    const by = await agents()
    await goto(page, `#/agent/${by["design-notes"].id}`)
    await takeOver(page)
    await clearToasts(page)
    await openLauncherEntry(page, "new-agent-from-worktree")
    await sleep(1200)
    await clickText(page, "demo-api", '[role="dialog"] button')
    await sleep(1600)
    await expectDialogOpen(page, "Worktrees in demo-api")
    await clickText(page, `^${OWN_BRANCH}`, '[role="dialog"] button')
    await sleep(900)
    await page.mouse.move(4, 4)
    await clearToasts(page)
    await expectVisible(page, '[data-testid="persons-worktree-caution"]', "the caution under the name box")
    await expectVisibleText(page, "startup command", {
      selector: '[data-testid="persons-worktree-caution"] *',
      what: "the caution's startup command sentence",
    })
    return await boxOf(page, ['[role="dialog"]'], 12)
  },
}
