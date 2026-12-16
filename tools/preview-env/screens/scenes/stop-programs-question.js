// The question Delete agent leads to when programs dux started elsewhere still
// have the agent's worktree as their current folder: a project terminal's shell
// and the program it runs, named, with Keep the worktree beside Stop and delete.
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
  project,
  sleep,
  takeOver,
} = require("../lib.js")

const NAME = "tidy-scratch"
const PROJECT_PATH = "/repos/demo-api"
const WORKTREE = `/data/dux/worktrees/demo-api/${NAME}`
const PID_FILE = "/tmp/stop-programs-scene.pid"
let openedTerminal = null

const projectTerminals = async (projectId) =>
  ((await get("/api/v1/workspace")).terminals || []).filter(
    (t) => t.owner.kind === "project" && t.owner.project_id === projectId,
  )

// The terminal this scene opened, then the agent and the worktree dux kept for the question.
async function removeScratch() {
  const demo = await project(PROJECT_PATH)
  for (const t of await projectTerminals(demo.id)) {
    if (t.id === openedTerminal) {
      await api("DELETE", `/api/v1/projects/${demo.id}/terminals/${t.id}?force_connected=true`).catch(() => {})
    }
  }
  openedTerminal = null
  containerSh(`rm -f ${PID_FILE}`)
  const stray = (await agents())[NAME]
  if (stray) {
    await api("DELETE", `/api/v1/sessions/${stray.id}?delete_worktree=true&force_connected=true`)
    await sleep(2000)
  }
  await api("DELETE", `/api/v1/projects/${demo.id}/worktrees?path=${encodeURIComponent(WORKTREE)}&delete_branch=true`).catch(() => {})
  await sleep(1500)
}

module.exports = {
  file: "stop-programs-question.png",
  viewport: "desktop",
  async shoot(page, { after }) {
    after(removeScratch)
    await removeScratch()
    const demo = await project(PROJECT_PATH)
    await createAgent({ kind: "new", project_id: demo.id, name: NAME, copy_uncommitted_changes: false })
    let made
    for (let i = 0; i < 30 && !made; i++) {
      made = (await agents())[NAME]
      if (!made) await sleep(500)
    }
    if (!made) throw new Error(`the agent ${NAME} never appeared`)
    // A project terminal whose shell stands in the worktree, running a program.
    const before = (await projectTerminals(demo.id)).map((t) => t.id)
    await api("POST", `/api/v1/projects/${demo.id}/terminals`)
    await sleep(1500)
    const added = (await projectTerminals(demo.id)).find((t) => !before.includes(t.id))
    if (!added) throw new Error("the new project terminal never appeared")
    openedTerminal = added.id
    await goto(page, `#/project/${demo.id}/terminal/${added.id}`)
    await takeOver(page)
    await page.mouse.click(700, 400)
    await sleep(500)
    await page.keyboard.type(`cd ${WORKTREE} && { sleep 3000 & echo $! > ${PID_FILE}; wait; }`, { delay: 15 })
    await page.keyboard.press("Enter")
    await sleep(1500)
    await goto(page, `#/agent/${made.id}`)
    await takeOver(page)
    await clearToasts(page)
    await clickLabel(page, "Session actions")
    await sleep(600)
    await clickText(page, "^Delete agent…$", "[role=menuitem]")
    await sleep(1800)
    await page.evaluate(() => document.querySelector("#delete-worktree")?.click())
    await sleep(600)
    await clickText(page, "^Delete$", '[role="dialog"] button')
    await sleep(3000)
    await page.mouse.move(4, 4)
    await clearToasts(page)
    await expectDialogOpen(page, "Stop the programs in this worktree?")
    await expectVisibleText(page, "sleep", { selector: '[role="dialog"] *', what: "the program named in the question" })
    await expectVisibleText(page, "Stop and delete", { selector: '[role="dialog"] button', what: "the stop button" })
    await expectVisibleText(page, "Keep the worktree", { selector: '[role="dialog"] button', what: "the keep button" })
    return await boxOf(page, ['[role="dialog"]'], 12)
  },
}
