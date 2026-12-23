// The Delete agent dialog for an agent in a worktree the person made: no
// worktree or branch box, and the sentence that both stay as they are.
const {
  api,
  agents,
  boxOf,
  clearToasts,
  clickLabel,
  clickText,
  containerSh,
  createAgent,
  expectDialogOpen,
  expectVisibleText,
  get,
  goto,
  sleep,
  takeOver,
} = require("../lib.js")

const NAME = "retry-budget"
// Made with git outside dux's worktrees folder, as a person would; removed
// afterwards with its branch, once the agent is gone.
const OWN_WORKTREE = "/root/retry-budget"
const OWN_BRANCH = "retry-budget"

function addOwnWorktree() {
  containerSh(
    `cd /repos/demo-api
     git worktree list --porcelain | grep -qx 'worktree ${OWN_WORKTREE}' ||
       git worktree add -q -B ${OWN_BRANCH} ${OWN_WORKTREE} HEAD`,
  )
}

// The agent first: dux leaves the person's worktree alone, so the scene removes
// it with git only once no agent works in it.
async function removeAgentAndWorktree() {
  const stray = (await agents())[NAME]
  if (stray) {
    await api("DELETE", `/api/v1/sessions/${stray.id}?force_connected=true`)
    for (let i = 0; i < 30 && (await agents())[NAME]; i++) await sleep(500)
  }
  containerSh(
    `cd /repos/demo-api
     git worktree remove --force ${OWN_WORKTREE} 2>/dev/null || true
     git branch -D ${OWN_BRANCH} 2>/dev/null || true`,
  )
}

module.exports = {
  file: "delete-agent-own-worktree.png",
  viewport: "desktop",
  async shoot(page, { after }) {
    // Registered first so a scene that fails half way still removes the agent
    // and the worktree the scene made.
    after(removeAgentAndWorktree)
    await removeAgentAndWorktree()
    addOwnWorktree()
    const demoApi = (await get("/api/v1/projects")).find((p) => p.name === "demo-api")
    if (!demoApi) throw new Error("delete-agent-own-worktree: no project demo-api")
    await createAgent({
      kind: "from_worktree",
      project_id: demoApi.id,
      worktree_path: OWN_WORKTREE,
      name: NAME,
    })
    let made
    for (let i = 0; i < 30 && !made; i++) {
      made = (await agents())[NAME]
      if (!made) await sleep(500)
    }
    if (!made) throw new Error(`the agent ${NAME} never appeared`)
    if (made.workspace.kind !== "external") {
      throw new Error(`delete-agent-own-worktree: the agent runs in a ${made.workspace.kind} workspace`)
    }
    await goto(page, `#/agent/${made.id}`)
    await takeOver(page)
    await clearToasts(page)
    await clickLabel(page, "Session actions")
    await sleep(600)
    await clickText(page, "^Delete agent…$", "[role=menuitem]")
    await sleep(1800)
    await page.mouse.move(4, 4)
    await clearToasts(page)
    await expectDialogOpen(page, "Delete agent")
    await expectVisibleText(page, "stay as they are", { selector: '[role="dialog"] *' })
    const boxes = await page.evaluate(
      () => document.querySelectorAll('[role="dialog"] [role="checkbox"]').length,
    )
    if (boxes !== 0) throw new Error(`delete-agent-own-worktree: the dialog has ${boxes} boxes`)
    return await boxOf(page, ['[role="dialog"]'], 12)
  },
}
