// A file open in the editor is noticed as changed on disk while the person looks
// at it, also when the change leaves its git status and its counts of added and
// removed lines as they were: a buffer with no unsaved edits shows the new
// content, and one with unsaved edits shows the changed-on-disk banner.

const EDITOR_AGENT = "add-rate-limits"
const FILE = "README.md"
const WORKTREE = "/data/dux/worktrees/demo-api/add-rate-limits"
const BACKUP = "/tmp/checks-editor-same-count-edit.README.md"

// Replaces the first character of the file's first line with `letter`, which
// keeps the file's size and its number of lines.
const overwriteFirstCharacter = (H, letter) =>
  H.lib.containerSh(`sed -i '1s/^./${letter}/' ${WORKTREE}/${FILE}`)

const firstLineStartsWith = (letter) => () =>
  [...document.querySelectorAll(".monaco-editor .view-line")].some((line) => (line.textContent || "").startsWith(letter))

module.exports = {
  protects:
    "A file open in the editor shows an edit on disk that keeps its status and its counts of added and removed lines, without the window gaining focus or a tab switch: a buffer with no unsaved edits shows the new content, and one with unsaved edits shows the changed-on-disk banner.",
  async run(ctx, H) {
    const agent = await H.agentId(EDITOR_AGENT)
    ctx.after(() => H.lib.containerSh(`test -f ${BACKUP} && cp ${BACKUP} ${WORKTREE}/${FILE} && rm -f ${BACKUP} || true`))
    H.lib.containerSh(`cp ${WORKTREE}/${FILE} ${BACKUP}`)

    const dev = await H.device(ctx, "computer")
    await H.goto(dev, "")
    await H.openEditor(dev, agent)
    await H.press(dev, { name: `^${FILE}$`, selector: "button" })
    await H.waitFor(dev.page, () => !!document.querySelector(".monaco-editor .view-line"), "the editor to show the file", { timeout: 10000 })

    // The file's first edit moves its counts, so the page learns of the file's row first.
    H.lib.containerSh(`printf 'a line the check added\\n' >> ${WORKTREE}/${FILE}`)
    await H.waitFor(dev.page, () => (document.body.textContent || "").includes("a line the check added"), "the first edit to show in the editor", { timeout: 20000 })

    overwriteFirstCharacter(H, "Q")
    await H.waitFor(dev.page, firstLineStartsWith("Q"), "the same-count edit to show in a buffer with no unsaved edits, with no focus or tab switch", { timeout: 20000 })

    await dev.page.click(".monaco-editor .view-lines")
    await dev.page.keyboard.type("x")
    overwriteFirstCharacter(H, "Z")
    await H.waitFor(
      dev.page,
      () => [...document.querySelectorAll("button")].some((b) => /^Reload from disk$/.test(b.textContent || "") && b.getBoundingClientRect().width > 0),
      "the changed-on-disk banner over a buffer with unsaved edits, after an edit that keeps the counts",
      { timeout: 20000 },
    )
    await dev.page.close()
  },
}
