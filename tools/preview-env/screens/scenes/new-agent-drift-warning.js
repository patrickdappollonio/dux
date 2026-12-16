// The New agent dialog for a project whose branch and origin have each moved on,
// with uncommitted changes to copy: the warning that the agent starts behind origin.
const {
  api,
  boxOf,
  clearToasts,
  clickText,
  containerSh,
  expectDialogOpen,
  expectVisibleText,
  get,
  goto,
  openNewAgent,
  sleep,
} = require("../lib.js")

const NAME = "demo-drift"
const REPO = `/repos/${NAME}`
const ORIGIN = `/repos/${NAME}-origin.git`
const OTHER = `/repos/${NAME}-other`

async function removeDrift() {
  const found = (await get("/api/v1/projects")).find((p) => p.path === REPO)
  if (found) {
    await api("DELETE", `/api/v1/projects/${found.id}`)
    await sleep(1000)
  }
  containerSh(`rm -rf ${REPO} ${ORIGIN} ${OTHER}`)
}

module.exports = {
  file: "new-agent-drift-warning.png",
  viewport: "desktop",
  async shoot(page, { after }) {
    after(removeDrift)
    await removeDrift()
    // A repository whose main has one commit origin lacks, while origin has two
    // that main lacks, as of the last fetch; and a file not yet committed.
    containerSh(
      `git init -q --bare -b main ${ORIGIN}
       git clone -q ${ORIGIN} ${REPO} 2>/dev/null
       cd ${REPO}
       git config user.email you@example.com && git config user.name You
       echo base > app.txt && git add app.txt && git commit -qm "Start the project"
       git push -q origin main
       git clone -q ${ORIGIN} ${OTHER}
       cd ${OTHER}
       git config user.email you@example.com && git config user.name You
       echo one > one.txt && git add one.txt && git commit -qm "Add the first server change"
       echo two > two.txt && git add two.txt && git commit -qm "Add the second server change"
       git push -q origin main
       cd ${REPO}
       echo local > local.txt && git add local.txt && git commit -qm "Add a local change"
       git fetch -q origin
       echo draft > draft.txt`,
    )
    await api("POST", "/api/v1/projects", { path: REPO, name: NAME })
    await sleep(1500)
    await goto(page, "")
    await openNewAgent(page)
    await clickText(page, NAME, '[role="dialog"] button')
    await sleep(1400)
    // The warning is said only while the copy box is ticked.
    await page.evaluate(() => {
      const box = [...document.querySelectorAll('[role="dialog"] [role="checkbox"]')].find(
        (b) => /uncommitted changes/i.test(b.closest("label,div")?.textContent || ""),
      )
      if (box && box.getAttribute("aria-checked") !== "true") box.click()
    })
    await sleep(1500)
    await page.mouse.move(4, 4)
    await clearToasts(page)
    await expectDialogOpen(page, `New agent in ${NAME}`)
    await expectVisibleText(page, "The agent will start from the local", { selector: '[role="dialog"] *', what: "the drift warning" })
    await expectVisibleText(page, "Untick the box", { selector: '[role="dialog"] *', what: "the way out in the warning" })
    return await boxOf(page, ['[role="dialog"]'], 12)
  },
}
