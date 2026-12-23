// The worktree manager, reached as the way to start an agent in a worktree no
// agent holds: a worktree the person made with git, in a group of its own, above
// the worktrees dux made that an agent holds.
const {
  agents,
  boxOf,
  clearToasts,
  clickText,
  containerSh,
  expectDialogOpen,
  expectVisibleText,
  goto,
  openLauncherEntry,
  sleep,
  takeOver,
} = require("../lib.js")

// Made with git outside dux's worktrees folder, as a person would; removed
// afterwards with its branch, so no other scene lists it.
const OWN_WORKTREE = "/root/retry-budget"
const OWN_BRANCH = "retry-budget"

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

module.exports = {
  file: "worktree-manager-dialog.png",
  viewport: "desktop",
  async shoot(page, { after }) {
    after(removeOwnWorktree)
    addOwnWorktree()
    const by = await agents()
    await goto(page, `#/agent/${by["design-notes"].id}`)
    await takeOver(page)
    await clearToasts(page)
    await openLauncherEntry(page, "new-agent-from-worktree")
    await sleep(1200)
    await clickText(page, "demo-api", '[role="dialog"] button')
    await sleep(1600)
    await clearToasts(page)
    // The manager rather than the project picker that opens it, with the
    // person's own worktree in its group and the worktrees agents hold below it.
    await expectDialogOpen(page, "Worktrees in demo-api")
    await expectVisibleText(page, "Your own worktrees", { what: "the group of the person's worktrees" })
    await expectVisibleText(page, OWN_BRANCH, { what: "the person's worktree" })
    await expectVisibleText(page, "Already has an agent", { what: "the group of held worktrees" })
    return await boxOf(page, ['[role="dialog"]'], 12)
  },
}
