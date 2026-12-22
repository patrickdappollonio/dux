// A dialog's statement about its whole action is a callout, red when the confirm
// loses something and yellow for a caution, and on a short phone (390x480) the
// dialog's buttons stay in view with it. Opened on the editor's save conflict:
// the file changed on disk (a red callout beside the plain fact) and the file
// deleted (a yellow one).
const AGENT = "add-rate-limits"
const FILE = "README.md"
const WORKTREE = "/data/dux/worktrees/demo-api/add-rate-limits"
const BACKUP = "/tmp/checks-dialog-callouts-phone.README.md"
const WIDTH = 390
const HEIGHT = 480

// The dialog's callouts as the page paints them: the frame decides the kind, and
// what is said is the text a screen reader reads.
function calloutsIn() {
  const dialog = [...document.querySelectorAll('[role="dialog"],[role="alertdialog"]')].filter(
    (d) => !d.hasAttribute("data-closed"),
  ).at(-1)
  if (!dialog) return { ok: false, seen: "no dialog is open" }
  const frames = { red: "border-destructive/50", yellow: "border-dux-warning/40" }
  const found = [...dialog.querySelectorAll("[role=note],[role=alert],[role=status]")].flatMap((el) => {
    const kind = Object.keys(frames).find((k) => el.classList.contains(frames[k]))
    return kind ? [{ kind, role: el.getAttribute("role"), text: el.textContent.replace(/\s+/g, " ").trim() }] : []
  })
  const buttons = [...dialog.querySelectorAll("button")]
    .filter((b) => b.getBoundingClientRect().width > 0)
    .map((b) => {
      const r = b.getBoundingClientRect()
      return { name: window.__checkNameOf(b), top: r.top, bottom: r.bottom }
    })
  return { callouts: found, buttons, plain: dialog.textContent.replace(/\s+/g, " ") }
}

async function expectDialog(H, dev, { title, kind, spoken, fact, said }) {
  await H.waitForDialog(dev, title)
  const seen = await H.waitFor(dev.page, calloutsIn, `the "${title}" dialog's callouts`)
  H.expect(
    seen.callouts.length === 1 && seen.callouts[0].kind === kind,
    `"${title}" should have one ${kind} callout; it has ${JSON.stringify(seen.callouts.map((c) => c.kind))}`,
  )
  const [callout] = seen.callouts
  H.expect(callout.role === "note", `the ${kind} callout of "${title}" should be a standing note; its role is ${callout.role}`)
  H.expect(callout.text.startsWith(spoken), `the ${kind} callout of "${title}" should begin with the hidden word "${spoken}"; it reads "${callout.text}"`)
  H.expect(callout.text.includes(said), `the ${kind} callout of "${title}" should say "${said}"; it reads "${callout.text}"`)
  H.expect(!callout.text.includes(fact), `"${fact}" is a plain fact and should stand outside the ${kind} callout of "${title}"; it reads "${callout.text}"`)
  H.expect(seen.plain.includes(fact), `"${title}" should state "${fact}" as plain text`)
  const out = seen.buttons.filter((b) => b.top < 0 || b.bottom > HEIGHT)
  H.expect(
    seen.buttons.length >= 2 && out.length === 0,
    `on a ${WIDTH}x${HEIGHT} phone every button of "${title}" should stay in view; out of view: ${out.map((b) => `"${b.name}" ${Math.round(b.top)}-${Math.round(b.bottom)}`).join(", ") || "none, but fewer than two buttons"}`,
  )
}

module.exports = {
  protects:
    "A dialog's statement about its action is a callout of the right kind, red for what a confirm loses and yellow for a caution, read by a screen reader with its kind first, and the buttons stay in view on a 390x480 phone: the save conflict for a file changed on disk (red, the fact outside it) and for a file deleted (yellow).",
  async run(ctx, H) {
    const agent = await H.agentId(AGENT)
    ctx.after(() => H.lib.containerSh(`test -f ${BACKUP} && cp ${BACKUP} ${WORKTREE}/${FILE} && rm -f ${BACKUP} || true`))
    H.lib.containerSh(`cp ${WORKTREE}/${FILE} ${BACKUP}`)
    const dev = await H.device(ctx, "phone", { width: WIDTH, height: HEIGHT })
    await H.openEditor(dev, agent)
    await H.press(dev, { name: `^${FILE}$`, selector: "button" })
    await H.waitFor(dev.page, () => !!document.querySelector(".monaco-editor"), "the editor to mount", { timeout: 10000 })
    await dev.page.click(".monaco-editor .view-lines")
    await dev.page.keyboard.type("x")

    H.lib.containerSh(`printf 'changed on disk\\n' >> ${WORKTREE}/${FILE}`)
    await dev.page.keyboard.down("Control")
    await dev.page.keyboard.press("KeyS")
    await dev.page.keyboard.up("Control")
    await expectDialog(H, dev, {
      title: "^The file changed on disk$",
      kind: "red",
      spoken: "Danger:",
      fact: "so nothing was saved",
      said: "Saving anyway replaces whatever is on disk now",
    })
    await H.press(dev, { name: "^Cancel$", selector: "button", within: H.DIALOG })
    await H.waitForNoDialog(dev, "the save conflict on Cancel")

    H.lib.containerSh(`rm -f ${WORKTREE}/${FILE}`)
    await dev.page.keyboard.down("Control")
    await dev.page.keyboard.press("KeyS")
    await dev.page.keyboard.up("Control")
    await expectDialog(H, dev, {
      title: "^That file is gone$",
      kind: "yellow",
      spoken: "Caution:",
      fact: "so nothing was saved",
      said: "You can write your version back",
    })
    await H.press(dev, { name: "^Cancel$", selector: "button", within: H.DIALOG })
    await H.waitForNoDialog(dev, "the save conflict on Cancel")
  },
}
