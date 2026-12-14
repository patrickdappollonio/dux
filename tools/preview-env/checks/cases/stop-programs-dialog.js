// Deleting a worktree no agent holds, while a program dux started stands in it,
// asks whether to stop the program and delete the worktree; Keep the worktree
// is the safe button, and keeping leaves the worktree where it was. The program
// is a sleep started from the standalone terminal, with the worktree as its
// current folder.
const { standaloneRow } = require("../terminalRows.js")

const PROJECT = "demo-api"
const REPO = `/repos/${PROJECT}`
const BRANCH = "checks-stop-programs"
const WORKTREE = `/data/dux/worktrees/${PROJECT}/${BRANCH}`
const SLEEP = "7771"

const worktreeExists = (H) => H.lib.containerSh(`test -d ${WORKTREE} && echo yes || echo no`).trim() === "yes"

// Opens the project's worktree manager from the launcher's ▾ and presses Delete
// worktree… on the check's own worktree, then its confirm's Delete worktree.
async function askToDelete(H, dev) {
  await H.goto(dev, "")
  await H.press(dev, { name: "^More ways to start$", selector: "button" })
  await H.press(dev, { name: "worktree", selector: '[role="menu"] [data-row-id="new-agent-from-worktree"]' })
  await H.waitForDialog(dev, "^New agent from existing worktree$")
  await H.press(dev, { name: `^${PROJECT}$`, selector: "button", within: H.DIALOG })
  await H.waitForDialog(dev, `^Worktrees in ${PROJECT}$`)
  const at = await H.until(
    () =>
      dev.page.evaluate((branch) => {
        const dialog = [...document.querySelectorAll('[role="dialog"]')].at(-1)
        const menus = [...dialog.querySelectorAll('button[aria-label="Worktree actions"]')]
        const index = menus.findIndex((b) => (b.closest("li,[role=row],div")?.parentElement?.textContent || "").includes(branch))
        return index >= 0 ? index : null
      }, BRANCH),
    `the worktree list to show ${BRANCH}`,
  )
  await H.press(dev, { name: "^Worktree actions$", selector: "button", within: H.DIALOG, nth: at })
  await H.press(dev, { name: "^Delete worktree…$", selector: "[role=menuitem]" })
  await H.waitForDialog(dev, `^Delete the worktree for ${BRANCH}\\?$`)
  await H.press(dev, { name: "^Delete worktree$", selector: "button", within: H.DIALOG })
}

async function check(H, dev, what) {
  await askToDelete(H, dev)
  const ask = await H.waitForDialog(dev, "^Stop the program in this worktree\\?$")
  H.expect(
    ask.buttons.some((b) => b.name === "Stop and delete" && !b.disabled),
    `on ${what} the question should offer Stop and delete; its buttons are ${JSON.stringify(ask.buttons.map((b) => b.name))}`,
  )
  const focus = await H.focused(dev.page)
  H.expect(/Keep the worktree/.test(JSON.stringify(focus)), `on ${what} the question should open with focus on Keep the worktree; focus is on ${JSON.stringify(focus)}`)
  const sentence = await dev.page.evaluate(() => [...document.querySelectorAll('[role="dialog"],[role="alertdialog"]')].at(-1).textContent)
  H.expect(/sleep \(pid \d+/.test(sentence) && /Terminal 1/.test(sentence), `on ${what} the question should name the program (sleep) and the terminal it runs under; it reads "${sentence.replace(/\s+/g, " ").trim()}"`)
  // A name drawn as a chip is followed by its closing parenthesis with nothing between: no space in
  // the text, and the parenthesis starts where the chip's box ends.
  const paren = await dev.page.evaluate(() => {
    const dialog = [...document.querySelectorAll('[role="dialog"],[role="alertdialog"]')].at(-1)
    const chip = [...dialog.querySelectorAll('[data-slot="inline-code"]')].find((c) => c.nextSibling instanceof Text && c.nextSibling.data.startsWith(")"))
    if (!chip) return null
    const range = document.createRange()
    range.setStart(chip.nextSibling, 0)
    range.setEnd(chip.nextSibling, 1)
    return { gap: range.getBoundingClientRect().left - chip.getBoundingClientRect().right }
  })
  H.expect(paren !== null, `on ${what} the question should have a chip directly followed by a closing parenthesis; it reads "${sentence.replace(/\s+/g, " ").trim()}"`)
  H.expect(paren.gap < 2, `on ${what} the closing parenthesis should touch the chip before it; there is ${paren.gap}px between them`)
  await H.press(dev, { name: "^Keep the worktree$", selector: "button", within: H.DIALOG })
  await H.waitForDialogGone(dev, "^Stop the program in this worktree\\?$", "the stop-programs question")
  H.expect(worktreeExists(H), `on ${what} Keep the worktree should leave ${WORKTREE} in place; it is gone`)
}

module.exports = {
  protects:
    "Deleting a worktree no agent holds while a program dux started stands in it asks to stop the program and delete the worktree, on a computer and on a phone, names the program, opens with Keep the worktree focused, and keeping leaves the worktree where it was.",
  async run(ctx, H) {
    const { hash } = await standaloneRow(H)
    ctx.after(() =>
      H.lib.containerSh(
        `pkill -f '[s]leep ${SLEEP}' || true
         git -C ${REPO} worktree remove --force ${WORKTREE} 2>/dev/null || true
         git -C ${REPO} worktree prune
         if git -C ${REPO} rev-parse --verify --quiet refs/heads/${BRANCH} >/dev/null; then git -C ${REPO} branch -q -D -- ${BRANCH}; fi`,
      ),
    )
    H.lib.containerSh(`git -C ${REPO} worktree add -q -b ${BRANCH} ${WORKTREE}`)

    // The program is started the way a person starts one: typed into the terminal.
    const term = await H.device(ctx, "computer")
    await H.goto(term, hash)
    await H.drive(term)
    await term.page.click('[data-testid="terminal-container"]')
    await term.page.keyboard.type(`(cd ${WORKTREE} && exec sleep ${SLEEP}) &`)
    await term.page.keyboard.press("Enter")
    await H.until(
      () => H.lib.containerSh(`pgrep -f '[s]leep ${SLEEP}' || true`).trim() || null,
      `the program to be running in ${WORKTREE}`,
    )

    await check(H, await H.device(ctx, "computer"), "a computer")
    await check(H, await H.device(ctx, "phone"), "a phone")
  },
}
