// The code editor opened as a dialog on a computer draws every control with
// words as an outlined button with no underline, at the dialog buttons' height:
// the status bar's Copy path, encoding, language and Open local editor, and the
// changed-on-disk banner's Keep mine. Run on a computer and on a computer-width
// window under a finger, which takes the 40px height.
const { DEVICES } = require("../buttons.js")

const EDITOR_AGENT = "add-rate-limits"
const FILE = "README.md"
const WORKTREE = "/data/dux/worktrees/demo-api/add-rate-limits"
const BACKUP = "/tmp/checks-dialog-editor-buttons.README.md"

const CONTROLS = [
  { label: "Copy path", name: /^Copy path / },
  { label: "File encoding", name: /^File encoding: / },
  { label: "Syntax language", name: /^Syntax language: / },
  { label: "Open local editor", name: /^Open local editor$/ },
  { label: "Keep mine", name: /^Keep mine$/ },
  { label: "Reload from disk", name: /^Reload from disk$/ },
]

function measure(sources) {
  const rows = sources.map((s) => {
    const re = new RegExp(s.source)
    const el = [...document.querySelectorAll("button")].find(
      (b) => b.getBoundingClientRect().width > 0 && re.test(window.__checkNameOf(b)),
    )
    if (!el) return { label: s.label, missing: true }
    const style = getComputedStyle(el)
    return {
      label: s.label,
      height: el.getBoundingClientRect().height,
      border: parseFloat(style.borderTopWidth),
      underlined: /underline/.test(style.textDecorationLine),
    }
  })
  return rows.some((r) => r.missing) ? { ok: false, seen: rows.filter((r) => r.missing).map((r) => r.label).join(", ") + " not shown yet" } : rows
}

module.exports = {
  protects:
    "The code editor opened as a dialog draws its status bar's Copy path, encoding, language and Open local editor buttons and the changed-on-disk banner's Keep mine as outlined buttons with no underline, at the dialog buttons' height, on a computer and under a finger.",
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
      H.lib.containerSh(`printf 'changed on disk\\n' >> ${WORKTREE}/${FILE}`)
      const sources = CONTROLS.map((c) => ({ label: c.label, source: c.name.source }))
      const seen = await H.waitFor(dev.page, measure, "the status bar's controls and the disk banner", { timeout: 20000, arg: sources })
      for (const c of seen) {
        H.expect(
          c.border >= 1 && !c.underlined,
          `on ${spec.what}, "${c.label}" in the dialog editor should be an outlined button with no underline; it has a ${c.border}px border and is ${c.underlined ? "underlined" : "not underlined"}`,
        )
        if (c.label === "Reload from disk") continue
        H.expect(
          H.near(c.height, c.label === "Keep mine" ? seen.find((r) => r.label === "Reload from disk").height : want, 0.5),
          `on ${spec.what}, "${c.label}" should be ${c.label === "Keep mine" ? "as tall as the Reload from disk beside it" : `${want}px tall like a dialog button`}; it is ${Math.round(c.height * 10) / 10}px`,
        )
      }
      await dev.page.close()
      H.lib.containerSh(`cp ${BACKUP} ${WORKTREE}/${FILE}`)
    }
  },
}
