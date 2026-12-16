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
// What the project had before this scene touched it, read once the scene's own
// leftovers from an earlier run are gone: the scene removes whatever else is there.
let baseline = null

const projectTerminals = async (projectId) =>
  ((await get("/api/v1/workspace")).terminals || []).filter(
    (t) => t.owner.kind === "project" && t.owner.project_id === projectId,
  )

const branchNames = () =>
  containerSh(`git -C ${PROJECT_PATH} for-each-ref --format='%(refname)' refs/heads`)
    .split("\n")
    .filter(Boolean)

// The process ids of everything whose current folder is the worktree or inside it.
const programsInWorktree = () =>
  containerSh(
    `for d in /proc/[0-9]*; do
       c=$(readlink "$d/cwd" 2>/dev/null || true)
       case "$c" in '${WORKTREE}'|'${WORKTREE}'/*) echo "\${d#/proc/}";; esac
     done`,
  )
    .split("\n")
    .filter(Boolean)

// A program the scene started runs in a process group of its own, so removing
// its terminal does not reach it, and it keeps the worktree in use until it ends.
async function stopPrograms() {
  for (const signal of ["TERM", "KILL"]) {
    const pids = programsInWorktree().filter((pid) => /^[0-9]+$/.test(pid))
    if (!pids.length) return
    containerSh(`kill -${signal} ${pids.join(" ")} 2>/dev/null || true`)
    await sleep(1000)
  }
  const left = programsInWorktree()
  if (left.length) throw new Error(`process ids ${left.join(", ")} still run in ${WORKTREE}`)
}

// Everything the scene made, whichever step it stopped at: the terminals the project
// gained, the program in them, the agent, its worktree and its branch. A step that
// fails does not stop the ones after it, and every failure is reported at the end.
async function removeScratch() {
  const failures = []
  const step = async (what, run) => {
    try {
      await run()
    } catch (error) {
      failures.push(`${what}: ${error.message}`)
    }
  }
  const demo = await project(PROJECT_PATH)
  if (baseline) {
    await step("closing the terminals the scene opened", async () => {
      for (const t of await projectTerminals(demo.id)) {
        if (!baseline.terminals.includes(t.id)) {
          await api("DELETE", `/api/v1/projects/${demo.id}/terminals/${t.id}?force_connected=true`)
        }
      }
    })
  }
  await step("stopping the program", stopPrograms)
  await step("deleting the agent", async () => {
    const stray = (await agents())[NAME]
    if (stray) {
      await api("DELETE", `/api/v1/sessions/${stray.id}?delete_worktree=true&force_connected=true`)
      await sleep(2000)
    }
  })
  await step("deleting the worktree", async () => {
    if (containerSh(`[ -e '${WORKTREE}' ] && echo yes || echo no`).trim() === "yes") {
      await api("DELETE", `/api/v1/projects/${demo.id}/worktrees?path=${encodeURIComponent(WORKTREE)}&delete_branch=true`)
      await sleep(1500)
    }
  })
  await step("checking nothing is left", async () => {
    const left = []
    if (containerSh(`[ -e '${WORKTREE}' ] && echo yes || echo no`).trim() === "yes") left.push(`the folder ${WORKTREE}`)
    if (containerSh(`git -C ${PROJECT_PATH} worktree list --porcelain`).includes(`worktree ${WORKTREE}\n`)) {
      left.push(`the worktree ${WORKTREE}`)
    }
    if ((await agents())[NAME]) left.push(`the agent ${NAME}`)
    left.push(...programsInWorktree().map((pid) => `process ${pid}`))
    if (baseline) {
      left.push(...branchNames().filter((b) => !baseline.branches.includes(b)).map((b) => `the branch ${b}`))
      left.push(
        ...(await projectTerminals(demo.id)).filter((t) => !baseline.terminals.includes(t.id)).map((t) => `the terminal ${t.id}`),
      )
    }
    if (left.length) throw new Error(left.join(", "))
  })
  if (failures.length) throw new Error(`cleaning up after ${NAME} failed: ${failures.join("; ")}`)
}

module.exports = {
  file: "stop-programs-question.png",
  viewport: "desktop",
  async shoot(page, { after }) {
    baseline = null
    after(removeScratch)
    await removeScratch()
    const demo = await project(PROJECT_PATH)
    baseline = { terminals: (await projectTerminals(demo.id)).map((t) => t.id), branches: branchNames() }
    await createAgent({ kind: "new", project_id: demo.id, name: NAME, copy_uncommitted_changes: false })
    let made
    for (let i = 0; i < 30 && !made; i++) {
      made = (await agents())[NAME]
      if (!made) await sleep(500)
    }
    if (!made) throw new Error(`the agent ${NAME} never appeared`)
    // A project terminal whose shell stands in the worktree, running a program.
    await api("POST", `/api/v1/projects/${demo.id}/terminals`)
    await sleep(1500)
    const added = (await projectTerminals(demo.id)).find((t) => !baseline.terminals.includes(t.id))
    if (!added) throw new Error("the new project terminal never appeared")
    await goto(page, `#/project/${demo.id}/terminal/${added.id}`)
    await takeOver(page)
    await page.mouse.click(700, 400)
    await sleep(500)
    await page.keyboard.type(`cd ${WORKTREE} && { sleep 3000 & wait; }`, { delay: 15 })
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
