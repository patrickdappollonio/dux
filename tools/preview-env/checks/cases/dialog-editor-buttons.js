// The code editor opened as a dialog draws its status bar's Copy path, encoding,
// language and Open local editor controls as a code editor's status bar does:
// no outline at rest, at the dialog buttons' height, and no underline. Its
// changed-on-disk banner's two actions, whether the file changed or was deleted,
// stay outlined buttons at that height. "Outlined" means a drawn border: every
// family button has a transparent 1px one. Run on a computer and on a
// computer-width window under a finger, which takes the 40px height.
const { DEVICES } = require("../buttons.js")

const EDITOR_AGENT = "add-rate-limits"
const FILE = "README.md"
const WORKTREE = "/data/dux/worktrees/demo-api/add-rate-limits"
const BACKUP = "/tmp/checks-dialog-editor-buttons.README.md"

const BAR = [
  { label: "Copy path", name: /^Copy path / },
  { label: "File encoding", name: /^File encoding: / },
  { label: "Syntax language", name: /^Syntax language: / },
  { label: "Open local editor", name: /^Open local editor$/ },
]
// The banner's two actions in each state the file can be in on disk.
const CHANGED = [
  { label: "Keep mine", name: /^Keep mine$/ },
  { label: "Reload from disk", name: /^Reload from disk$/ },
]
const DELETED = [
  { label: "Keep it open", name: /^Keep it open$/ },
  { label: "Close tab", name: /^Close tab$/ },
]

function measure(sources) {
  const rows = sources.map((s) => {
    const re = new RegExp(s.source)
    const el = [...document.querySelectorAll("button")].find(
      (b) => b.getBoundingClientRect().width > 0 && re.test(window.__checkNameOf(b)),
    )
    if (!el) return { label: s.label, missing: true }
    // A button React reuses for the next banner state transitions its border and
    // fill from the old look; measured mid-way it still wears the old one.
    if (el.getAnimations().length > 0) return { label: s.label, missing: true }
    const style = getComputedStyle(el)
    return {
      label: s.label,
      height: el.getBoundingClientRect().height,
      outlined: window.__checkBorderVisible(el),
      underlined: /underline/.test(style.textDecorationLine),
    }
  })
  return rows.some((r) => r.missing) ? { ok: false, seen: rows.filter((r) => r.missing).map((r) => r.label).join(", ") + " not shown yet or still changing" } : rows
}

module.exports = {
  protects:
    "The code editor opened as a dialog draws its status bar's Copy path, encoding, language and Open local editor buttons without an outline (no drawn border) and with no underline, and the changed-on-disk banner's two actions, in both its changed and its deleted state, as outlined buttons (a drawn border) with no underline; each is at the dialog buttons' height: 32px on a computer and 40px under a finger.",
  async run(ctx, H) {
    const agent = await H.agentId(EDITOR_AGENT)
    ctx.after(() => H.lib.containerSh(`test -f ${BACKUP} && cp ${BACKUP} ${WORKTREE}/${FILE} && rm -f ${BACKUP} || true`))
    H.lib.containerSh(`cp ${WORKTREE}/${FILE} ${BACKUP}`)
    for (const spec of [DEVICES[0], DEVICES[2]]) {
      const dev = await H.device(ctx, spec.kind, { width: spec.width, height: spec.height })
      await H.goto(dev, "")
      await H.openEditor(dev, agent)
      await H.press(dev, { name: `^${FILE}$`, selector: "button" })
      await H.waitFor(dev.page, () => !!document.querySelector(".monaco-editor"), "the editor to mount", { timeout: 10000 })
      const coarse = await dev.page.evaluate(() => matchMedia("(pointer: coarse)").matches)
      const want = coarse ? 40 : 32
      await dev.page.click(".monaco-editor .view-lines")
      await dev.page.keyboard.type("x")
      const judge = (seen, state) => {
        for (const c of seen) {
          const wantOutline = !BAR.some((b) => b.label === c.label)
          H.expect(
            c.outlined === wantOutline && !c.underlined,
            `on ${spec.what}, "${c.label}" in the dialog editor (${state}) should ${wantOutline ? "be an outlined button" : "have no outline"} and no underline; its border is ${c.outlined ? "drawn" : "not drawn"} and it is ${c.underlined ? "underlined" : "not underlined"}`,
          )
          H.expect(
            H.near(c.height, want, 0.5),
            `on ${spec.what}, "${c.label}" in the dialog editor (${state}) should be ${want}px tall like a dialog button; it is ${Math.round(c.height * 10) / 10}px`,
          )
        }
      }
      H.lib.containerSh(`printf 'changed on disk\\n' >> ${WORKTREE}/${FILE}`)
      const changed = [...BAR, ...CHANGED].map((c) => ({ label: c.label, source: c.name.source }))
      judge(await H.waitFor(dev.page, measure, "the status bar's controls and the changed-on-disk banner", { timeout: 20000, arg: changed }), "file changed on disk")
      H.lib.containerSh(`rm -f ${WORKTREE}/${FILE}`)
      const deleted = DELETED.map((c) => ({ label: c.label, source: c.name.source }))
      judge(await H.waitFor(dev.page, measure, "the deleted-on-disk banner", { timeout: 20000, arg: deleted }), "file deleted on disk")
      await dev.page.close()
      H.lib.containerSh(`cp ${BACKUP} ${WORKTREE}/${FILE}`)
    }
  },
}
