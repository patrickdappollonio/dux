// A standalone agent in a folder dux created shows the empty card in its
// Changes pane until a file appears, lists new files as they are written, and
// deletes a file through the discard confirmation back to the empty card.

const C = require("../changesCentring.js")

const NAME = "checks-plain-folder"
const FILE = "notes.md"

function shellQuote(text) {
  return `'${String(text).replace(/'/g, `'\\''`)}'`
}

async function removeStray(H) {
  const stray = (await H.lib.agents())[NAME]
  if (stray) {
    await H.lib.api("DELETE", `/api/v1/sessions/${stray.id}?delete_folder=true&force_connected=true`)
  }
}

module.exports = {
  protects:
    "A standalone agent in a folder dux created shows No files yet while empty, lists a file written into the folder, and deletes it through the Discard confirmation back to the empty card.",
  async run(ctx, H) {
    ctx.after(() => removeStray(H))
    await removeStray(H)

    await H.lib.createAgent({ kind: "standalone_new_folder", name: NAME })
    const made = await H.until(async () => (await H.lib.agents())[NAME], `agent ${NAME} to appear`, { timeout: 15000 })
    H.expect(
      made.workspace && made.workspace.kind === "folder" && made.workspace.created_by_dux === true,
      `${NAME} should be a standalone agent in a folder dux created; workspace is ${JSON.stringify(made.workspace)}`,
    )
    const folderPath = made.workspace.folder_path
    H.expect(Boolean(folderPath), `${NAME} should report its folder_path; workspace is ${JSON.stringify(made.workspace)}`)

    const dev = await H.device(ctx, "computer")
    await H.goto(dev, H.agentHash(made.id))
    await H.drive(dev)

    // Open the Changes pane if a previous run left it hidden.
    await H.waitFor(
      dev.page,
      () => {
        if ((document.body.textContent || "").includes("No files yet")) return true
        const show = [...document.querySelectorAll("button")].find((b) =>
          /^Show Changes pane/.test(b.getAttribute("aria-label") || ""),
        )
        if (show) {
          show.click()
          return { ok: false, seen: "opened the hidden Changes pane" }
        }
        return { ok: false, seen: "waiting for the empty-folder card or Show Changes pane button" }
      },
      "the empty-folder card to appear in the Changes pane",
      { timeout: 12000 },
    )

    const emptyCard = await dev.page.evaluate(() => (document.body.textContent || "").replace(/\s+/g, " "))
    H.expect(
      emptyCard.includes("Files the agent creates in this folder show up here."),
      `the empty card should carry its description; body text does not contain it`,
    )

    // Write a file into the folder and wait for the pane's own timer to list it.
    H.lib.containerSh(`printf 'one\\ntwo\\nthree\\n' > ${shellQuote(`${folderPath}/${FILE}`)}`)

    const listed = await H.waitFor(
      dev.page,
      (fileName) => {
        const heading = [...document.querySelectorAll('[role="row"][aria-level="1"]')].find((r) =>
          (r.textContent || "").includes("Files"),
        )
        const row = [...document.querySelectorAll('[role="row"]')].find(
          (r) => r.getAttribute("aria-level") !== "1" && (r.textContent || "").includes(fileName),
        )
        if (!heading || !row) {
          return { ok: false, seen: `heading Files: ${Boolean(heading)}, row ${fileName}: ${Boolean(row)}` }
        }
        const marker = row.querySelector('[role="img"][aria-label]')
        row.scrollIntoView({ block: "nearest" })
        const rect = row.getBoundingClientRect()
        return {
          text: (row.textContent || "").replace(/\s+/g, " ").trim(),
          marker: marker ? marker.getAttribute("aria-label") : null,
          row: { x: rect.x, y: rect.y, width: rect.width, height: rect.height },
        }
      },
      `${FILE} to appear under Files in the Changes pane`,
      { arg: FILE, timeout: 15000 },
    )
    H.expect(listed.text.includes("+3"), `${FILE} row should show "+3"; it reads "${listed.text}"`)
    H.expect(listed.marker === "New", `${FILE} status mark should read "New"; it reads "${listed.marker}"`)

    await C.hoverRow(dev, listed.row)
    await H.press(dev, { name: `^Actions for ${FILE.replace(".", "\\.")}$`, selector: "button" })
    await H.press(dev, { name: "^Discard…$", selector: "[role=menuitem]" })

    const dlg = await H.waitForDialog(dev, `^Discard ${FILE.replace(".", "\\.")}\\?$`)
    const focused = await H.focused(dev.page)
    H.expect(
      focused && focused.name === "Cancel",
      `"${dlg.name}" should open with focus on Cancel; focus is on ${focused ? `${focused.tag} "${focused.name}"` : "nothing"}`,
    )
    const dialogText = await dev.page.evaluate(() =>
      (document.querySelector('[role="dialog"],[role="alertdialog"]')?.textContent || "").replace(/\s+/g, " "),
    )
    H.expect(
      dialogText.includes(`${FILE} will be permanently DELETED from disk. This action cannot be undone.`),
      `"${dlg.name}" should explain the permanent delete; it reads "${dialogText.slice(0, 260)}"`,
    )

    await H.press(dev, { name: "^Discard$", selector: "button", within: H.DIALOG })
    await H.waitForNoDialog(dev, "the discard confirmation")

    await H.waitFor(
      dev.page,
      (fileName) => {
        const hasRow = [...document.querySelectorAll('[role="row"]')].some((r) =>
          (r.textContent || "").includes(fileName),
        )
        const hasEmpty = (document.body.textContent || "").includes("No files yet")
        if (!hasRow && hasEmpty) return true
        return { ok: false, seen: `row still shown: ${hasRow}, empty card shown: ${hasEmpty}` }
      },
      `${FILE} to disappear and the empty card to return`,
      { arg: FILE, timeout: 12000 },
    )

    const onDisk = H.lib
      .containerSh(`if [ -e ${shellQuote(`${folderPath}/${FILE}`)} ]; then echo present; else echo gone; fi`)
      .trim()
    H.expect(onDisk === "gone", `${FILE} should be deleted from disk; container reported "${onDisk}"`)
  },
}
