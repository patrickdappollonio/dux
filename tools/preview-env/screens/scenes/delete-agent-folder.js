// The Delete agent dialog for a standalone agent whose folder dux created: the
// folder box ticked, naming the folder, and the count of files that go with it.
const {
  api,
  agents,
  boxOf,
  clearToasts,
  clickLabel,
  clickText,
  containerSh,
  expectDialogOpen,
  expectVisibleText,
  goto,
  sleep,
  takeOver,
} = require("../lib.js")

const NAME = "sketch-pad"

async function removeSketch() {
  const stray = (await agents())[NAME]
  if (stray) {
    await api("DELETE", `/api/v1/sessions/${stray.id}?delete_folder=true&force_connected=true`)
    await sleep(1000)
  }
}

module.exports = {
  file: "delete-agent-folder.png",
  viewport: "desktop",
  async shoot(page, { after }) {
    // Registered first so a scene that fails half way still removes the agent
    // and the folder dux made for it.
    after(removeSketch)
    await removeSketch()
    await api("POST", "/api/v1/sessions", { kind: "standalone_new_folder", name: NAME, provider: "claude" })
    let made
    for (let i = 0; i < 30 && !made; i++) {
      made = (await agents())[NAME]
      if (!made) await sleep(500)
    }
    if (!made) throw new Error(`the agent ${NAME} never appeared`)
    // A file or two in the folder, so the dialog has a count to give.
    const folder = made.workspace.folder_path
    containerSh(`printf 'sketches\\n' > '${folder}/ideas.md' && printf 'x\\n' > '${folder}/palette.txt'`)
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
    await expectVisibleText(page, "Also delete its folder", { selector: '[role="dialog"] *' })
    await expectVisibleText(page, "The folder holds 2 files.", { selector: '[role="dialog"] *' })
    const ticked = await page.evaluate(() => {
      const box = [...document.querySelectorAll('[role="dialog"] [role="checkbox"]')].find((b) =>
        /Also delete its folder/.test(b.closest("label,div")?.textContent || b.getAttribute("aria-label") || ""),
      )
      return box ? box.getAttribute("aria-checked") : "missing"
    })
    if (ticked !== "true") throw new Error(`delete-agent-folder: the folder box is not ticked (${ticked})`)
    return await boxOf(page, ['[role="dialog"]'], 12)
  },
}
