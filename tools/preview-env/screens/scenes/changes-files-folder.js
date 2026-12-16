// The Changes pane of a standalone agent whose folder dux created and which holds
// no git repository: one Files group listing the folder's files and subfolders.
const {
  api,
  agents,
  boxOf,
  clearToasts,
  containerSh,
  createAgent,
  expectNoCover,
  expectVisibleText,
  goto,
  sleep,
  takeOver,
} = require("../lib.js")

const NAME = "poster-draft"

async function removeDraft() {
  const stray = (await agents())[NAME]
  if (stray) {
    await api("DELETE", `/api/v1/sessions/${stray.id}?delete_folder=true&force_connected=true`)
    await sleep(1000)
  }
}

module.exports = {
  file: "changes-files-folder.png",
  viewport: "desktop",
  async shoot(page, { after }) {
    after(removeDraft)
    await removeDraft()
    await createAgent({ kind: "standalone_new_folder", name: NAME, provider: "claude" })
    let made
    for (let i = 0; i < 30 && !made; i++) {
      made = (await agents())[NAME]
      if (!made) await sleep(500)
    }
    if (!made) throw new Error(`the agent ${NAME} never appeared`)
    const folder = made.workspace.folder_path
    containerSh(
      `mkdir -p '${folder}/layouts' '${folder}/fonts'
       printf 'headline ideas\\n' > '${folder}/brief.md'
       printf 'x\\n' > '${folder}/palette.txt'
       printf 'x\\n' > '${folder}/layouts/front.svg'
       printf 'x\\n' > '${folder}/layouts/back.svg'`,
    )
    await goto(page, `#/agent/${made.id}`)
    await takeOver(page)
    await clearToasts(page)
    await page.evaluate(() =>
      document.querySelector('button[aria-label^="Show Changes pane"]')?.click(),
    )
    await sleep(2500)
    await expectNoCover(page)
    await expectVisibleText(page, "Files", { selector: "#changes-pane *", what: "the Files group" })
    await expectVisibleText(page, "brief.md", { selector: "#changes-pane *", what: "a file of the folder" })
    await expectVisibleText(page, "layouts", { selector: "#changes-pane *", what: "a subfolder" })
    // Cut below the last row, so the picture is the list and not the empty pane under it.
    const pane = await boxOf(page, ["#changes-pane"])
    const bottom = await page.evaluate(() => {
      const row = [...document.querySelectorAll("#changes-pane *")].filter(
        (el) => el.children.length === 0 && (el.textContent || "").trim() === "palette.txt",
      )[0]
      return row ? row.getBoundingClientRect().bottom : null
    })
    if (bottom === null) throw new Error("changes-files-folder: the last row never drew")
    return { ...pane, height: Math.min(pane.height, Math.round(bottom + 28 - pane.y)) }
  },
}
