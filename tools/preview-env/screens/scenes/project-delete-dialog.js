// The Delete project dialog: how many of dux's worktrees go, the person's own
// worktree that stays, and in red the uncommitted files and the commits no other
// branch holds that go with them.
const {
  agents,
  api,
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

const NAME = "billing-svc"
const REPO = `/repos/${NAME}`
const MINE = `/repos/${NAME}-hotfix`
const AGENTS = ["invoice-retry", "ledger-sync", "tax-rounding"]
const OWN = "hotfix-review"

async function removeBilling() {
  const found = (await get("/api/v1/projects")).find((p) => p.path === REPO)
  if (found) {
    await api("DELETE", `/api/v1/projects/${found.id}?delete_worktrees=true&force_connected=true`)
    for (let i = 0; i < 40; i++) {
      if (!(await get("/api/v1/projects")).some((p) => p.path === REPO)) break
      await sleep(500)
    }
  }
  containerSh(`rm -rf ${REPO} ${MINE}`)
}

module.exports = {
  file: "project-delete-dialog.png",
  viewport: "desktop",
  async shoot(page, { after }) {
    // Registered first so a scene that fails half way still removes the project.
    after(removeBilling)
    await removeBilling()
    containerSh(
      `git init -q -b main ${REPO}
       cd ${REPO}
       git config user.email you@example.com && git config user.name You
       echo "# billing-svc" > README.md && git add README.md && git commit -qm "Start the service"`,
    )
    const project = await api("POST", "/api/v1/projects", { path: REPO, name: NAME })
    await api("PATCH", `/api/v1/projects/${project.id}`, { provider: "fake" })
    for (const name of AGENTS) {
      await createAgent({ kind: "new", project_id: project.id, name, copy_uncommitted_changes: false })
    }
    const by = await agents()
    const at = (name) => by[name].workspace.worktree_path
    // Files nobody committed in two worktrees, and commits only one branch holds.
    containerSh(
      `cd ${at("ledger-sync")} && echo draft > reconcile.md && echo draft > ledger.toml
       cd ${at("tax-rounding")} && echo draft > rounding.rs && echo draft > rounding_test.rs && echo draft > NOTES.md
       for message in "Round per line item" "Round half to even" "Cover the edge cases"; do
         git commit -q --allow-empty -m "$message"
       done
       git -C ${REPO} worktree add -q -b ${NAME}-hotfix ${MINE}`,
    )
    await createAgent({ kind: "from_worktree", project_id: project.id, worktree_path: MINE, name: OWN })
    await sleep(1500)

    const agent = (await agents())[AGENTS[0]]
    await goto(page, `#/agent/${agent.id}`)
    await takeOver(page)
    await clearToasts(page)
    await clickLabel(page, "Session actions")
    await sleep(600)
    await clickText(page, `^Project ${NAME}…$`, "[role=menuitem]")
    await sleep(600)
    await clickText(page, "^Delete project…$", "[role=menuitem]")
    await sleep(2500)
    await page.mouse.move(4, 4)
    await clearToasts(page)
    await expectDialogOpen(page, "Delete project?")
    await expectVisibleText(page, "3 worktrees dux made are deleted.", { selector: '[role="dialog"] *' })
    await expectVisibleText(page, "stays as it is", { selector: '[role="dialog"] *' })
    await expectVisibleText(page, "aren't committed and will be deleted.", { selector: '[role="dialog"] *' })
    await expectVisibleText(page, "3 commits in", { selector: '[role="dialog"] *' })
    return await boxOf(page, ['[role="dialog"]'], 12)
  },
}
