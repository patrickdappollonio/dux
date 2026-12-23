// The person's own worktrees in the worktree manager, the caution for starting an
// agent in one, the confirmation for a worktree dux cannot place, Delete project
// and Delete agent, on a computer and at 390 wide; `protects` says what each holds.
const PROJECT = "demo-api"
const REPO = `/repos/${PROJECT}`
const MINE = "/root/checks-mine"
const DUX_WORKTREES = `/data/dux/worktrees/${PROJECT}`
const HOLDING = "add-rate-limits"
const INNER = `${DUX_WORKTREES}/${HOLDING}/checks-inner`
const DIRTY = "fix-login-redirect"
const AGENT = "api-hotfix"
const AGENT_BRANCH = "checks-own-agent"

const PHONE_WIDTH = 390

// The top dialog's text and callouts, each callout by the kind a screen reader
// hears first, and every element in it that reaches past the dialog's edges or
// the window's.
function readDialog() {
  const dialog = [...document.querySelectorAll('[role="dialog"],[role="alertdialog"]')]
    .filter((d) => !d.hasAttribute("data-closed"))
    .at(-1)
  if (!dialog) return { ok: false, seen: "no dialog is open" }
  const box = dialog.getBoundingClientRect()
  const text = (el) => el.textContent.replace(/\s+/g, " ").trim()
  const callouts = [...dialog.querySelectorAll("[role=note],[role=alert]")].flatMap((el) => {
    const said = text(el)
    const kind = said.startsWith("Caution:") ? "caution" : said.startsWith("Danger:") ? "danger" : null
    return kind ? [{ kind, said, top: el.getBoundingClientRect().top, bottom: el.getBoundingClientRect().bottom }] : []
  })
  const wide = [...dialog.querySelectorAll("*")]
    .filter((el) => {
      const r = el.getBoundingClientRect()
      if (r.width < 1 || r.height < 1) return false
      return r.right > Math.min(box.right, window.innerWidth) + 1 || r.left < Math.max(box.left, 0) - 1
    })
    .map((el) => `${el.tagName.toLowerCase()} "${text(el).slice(0, 40)}"`)
  return {
    text: text(dialog),
    callouts,
    wide,
    pageWide: document.documentElement.scrollWidth > window.innerWidth + 1,
    dialogOut: box.right > window.innerWidth + 1 || box.left < -1,
    checkboxes: dialog.querySelectorAll('[role=checkbox],input[type=checkbox]').length,
  }
}

async function read(H, dev) {
  return H.waitFor(dev.page, readDialog, "the open dialog to be read")
}

function noOverflow(H, seen, where) {
  H.expect(!seen.dialogOut, `${where} should fit in the window; the dialog reaches past its edges`)
  H.expect(!seen.pageWide, `${where} should not make the page scroll sideways`)
  H.expect(seen.wide.length === 0, `nothing in ${where} should reach past its edges; these do: ${seen.wide.slice(0, 5).join(", ")}`)
}

const one = (seen, kind) => seen.callouts.filter((c) => c.kind === kind)

async function openManager(H, dev) {
  await H.goto(dev, "")
  await H.press(dev, { name: "^More ways to start$", selector: "button" })
  await H.press(dev, { name: "worktree", selector: '[role="menu"] [data-row-id="new-agent-from-worktree"]' })
  await H.waitForDialog(dev, "^New agent from existing worktree$")
  await H.press(dev, { name: `^${PROJECT}$`, selector: "button", within: H.DIALOG })
  await H.waitForDialog(dev, `^Worktrees in ${PROJECT}$`)
  return H.waitFor(
    dev.page,
    () => {
      const seen = window.__readDialog()
      return seen.text && seen.text.includes("Your own worktrees") && seen.text.includes("checks-inner") ? seen : null
    },
    "the manager to list the person's worktrees and the one dux cannot place",
  )
}

async function manager(H, dev, what) {
  const seen = await openManager(H, dev)
  const after = (heading, text) => seen.text.indexOf(text) > seen.text.indexOf(heading) && seen.text.indexOf(heading) >= 0
  for (const caption of [
    `Agent ${AGENT} already works in it.`,
    "It has no branch checked out.",
    "Its folder is gone.",
  ]) {
    H.expect(after("Your own worktrees", caption), `on ${what} the person's worktrees should include a row saying "${caption}"; the manager reads "${seen.text}"`)
  }
  H.expect(
    !seen.text.includes("This is the project's own checkout."),
    `on ${what} the project's own checkout is not one of the person's worktrees and should not be listed; the manager reads "${seen.text}"`,
  )
  H.expect(
    after("dux cannot tell who made these", "checks-inner"),
    `on ${what} the worktree inside ${HOLDING} should be listed under "dux cannot tell who made these"; the manager reads "${seen.text}"`,
  )
  H.expect(!seen.text.includes("In use"), `on ${what} no worktree should be under "In use"; the manager reads "${seen.text}"`)
  for (const unavailable of [`checks-mine/${AGENT}`, "checks-mine/loose", "checks-mine/gone"]) {
    const offered = await dev.page.evaluate(
      (name) => [...[...document.querySelectorAll('[role="dialog"]')].at(-1).querySelectorAll("button")].some((b) => b.textContent.includes(name)),
      unavailable,
    )
    H.expect(!offered, `on ${what} the row for ${unavailable}, which cannot take an agent, should offer nothing to press`)
  }
  noOverflow(H, seen, `the manager on ${what}`)

  await H.press(dev, { name: "retry-budget", selector: "button", within: H.DIALOG })
  const picked = await H.waitFor(
    dev.page,
    () => {
      const now = window.__readDialog()
      return now.callouts && now.callouts.some((c) => c.kind === "caution") ? now : null
    },
    "the caution for the person's worktree picked",
  )
  const [caution] = one(picked, "caution")
  H.expect(
    /Worktree .*retry-budget and its branch checks-own-free are your own: dux did not create them and will not remove them\. The agent works in the folder as it is/.test(caution.said),
    `on ${what} the caution should be the engine's note on the person's worktree; it reads "${caution.said}"`,
  )
  const create = await dev.page.evaluate(() => {
    const dialog = [...document.querySelectorAll('[role="dialog"]')].at(-1)
    const button = [...dialog.querySelectorAll("button")].find((b) => window.__checkNameOf(b) === "Create agent")
    return button ? button.getBoundingClientRect().top : null
  })
  H.expect(create !== null && caution.bottom <= create, `on ${what} the caution should sit above Create agent (caution ends at ${Math.round(caution.bottom)}, Create agent starts at ${create === null ? "nowhere" : Math.round(create)})`)
  noOverflow(H, picked, `the manager with the person's worktree picked on ${what}`)

  const at = await H.until(
    () =>
      dev.page.evaluate(() => {
        const dialog = [...document.querySelectorAll('[role="dialog"]')].at(-1)
        const menus = [...dialog.querySelectorAll('button[aria-label="Worktree actions"]')]
        const index = menus.findIndex((b) => (b.parentElement?.textContent || "").includes("checks-inner"))
        return index >= 0 ? index : null
      }),
    "the actions of the worktree dux cannot place",
  )
  await H.press(dev, { name: "^Worktree actions$", selector: "button", within: H.DIALOG, nth: at })
  await H.press(dev, { name: "^Delete worktree…$", selector: "[role=menuitem]" })
  await H.waitForDialog(dev, "^Delete the worktree for checks-inner\\?$")
  const confirm = await read(H, dev)
  const [lost] = one(confirm, "danger")
  H.expect(
    lost && /dux cannot tell whether you or dux made the worktree at .*checks-inner, so it may hold your work\./.test(lost.said) && /Its branch checks-inner is kept/.test(lost.said),
    `on ${what} removing the worktree dux cannot place should say so in a red callout, keeping its branch; the callouts read ${JSON.stringify(confirm.callouts.map((c) => c.said))}`,
  )
  H.expect(confirm.checkboxes === 0, `on ${what} removing the worktree dux cannot place should offer no branch box; it has ${confirm.checkboxes}`)
  const focus = await H.focused(dev.page)
  H.expect(/Cancel/.test(JSON.stringify(focus)), `on ${what} that confirmation should open with Cancel focused; focus is on ${JSON.stringify(focus)}`)
  noOverflow(H, confirm, `the unknown-maker confirmation on ${what}`)
  await H.press(dev, { name: "^Cancel$", selector: "button", within: H.DIALOG })
  await H.waitForDialogGone(dev, "^Delete the worktree for checks-inner\\?$", "the unknown-maker confirmation")
}

async function deleteProject(H, dev, what, agentHash, going, takeOver) {
  await H.goto(dev, agentHash)
  // The computer drove the agent first, so the phone takes it over.
  if (takeOver) await H.takeOver(dev)
  else await H.drive(dev)
  await H.paneMenu(dev, `^Project ${PROJECT}…$`, "^Delete project…$")
  await H.waitForDialog(dev, "^Delete project\\?$")
  const seen = await H.waitFor(
    dev.page,
    () => {
      const now = window.__readDialog()
      return now.callouts && now.callouts.some((c) => c.kind === "danger") && now.text.includes("which holds another worktree") ? now : null
    },
    "Delete project to say what stays and what is lost",
  )
  H.expect(
    seen.text.includes(`its ${going + 2} agents, and the worktrees dux made for them on disk from dux`),
    `on ${what} Delete project should say its ${going + 2} agents and the worktrees dux made go, without a count; it reads "${seen.text}"`,
  )
  const [kept] = one(seen, "caution")
  H.expect(
    kept &&
      kept.said.startsWith(`Caution: ${going} worktrees dux made are deleted.`) &&
      /The worktree you made at .*api-hotfix stays as it is\./.test(kept.said) &&
      kept.said.includes(`${HOLDING}, which holds another worktree, is kept too.`),
    `on ${what} the one yellow callout should count the ${going} worktrees that go and say the person's worktree and ${HOLDING} stay; it reads "${kept && kept.said}"`,
  )
  H.expect(one(seen, "caution").length === 1, `on ${what} Delete project should have one yellow callout; it has ${one(seen, "caution").length}`)
  const [lost] = one(seen, "danger")
  H.expect(
    new RegExp(`in ${DIRTY} (aren't|isn't) committed and will be deleted`).test(lost.said) && !lost.said.includes(HOLDING) && !lost.said.includes(AGENT),
    `on ${what} the red callout should name ${DIRTY}'s uncommitted files and neither kept worktree; it reads "${lost.said}"`,
  )
  H.expect(!seen.text.includes("could not look"), `on ${what} Delete project should not say dux could not look for uncommitted files; it reads "${seen.text}"`)
  const top = await H.topDialog(dev.page)
  H.expect(
    top.buttons.some((b) => b.name === `Delete project and ${going} worktrees`),
    `on ${what} the confirm should say what it deletes; the buttons are ${JSON.stringify(top.buttons.map((b) => b.name))}`,
  )
  const focus = await H.focused(dev.page)
  H.expect(/Cancel/.test(JSON.stringify(focus)), `on ${what} Delete project should open with Cancel focused; focus is on ${JSON.stringify(focus)}`)
  noOverflow(H, seen, `Delete project on ${what}`)
  await H.press(dev, { name: "^Cancel$", selector: "button", within: H.DIALOG })
  await H.waitForNoDialog(dev, "Delete project on Cancel")

  await H.paneMenu(dev, "^Delete agent…$")
  await H.waitForDialog(dev, "^Delete agent\\?$")
  const agent = await read(H, dev)
  H.expect(agent.checkboxes === 0, `on ${what} Delete agent of the agent in the person's worktree should offer no box; it has ${agent.checkboxes}`)
  H.expect(
    new RegExp(`Its worktree .*api-hotfix and its branch ${AGENT_BRANCH} stay as they are: you made them, and dux never removes either\\.`).test(agent.text),
    `on ${what} Delete agent should say the worktree and its branch stay; it reads "${agent.text}"`,
  )
  noOverflow(H, agent, `Delete agent on ${what}`)
  await H.press(dev, { name: "^Cancel$", selector: "button", within: H.DIALOG })
  await H.waitForNoDialog(dev, "Delete agent on Cancel")
}

module.exports = {
  protects:
    "On a computer and at 390 wide, the worktree manager lists the person's own worktrees apart, each one to pick or saying why not, and one dux cannot place on its own; picking the person's shows the engine's caution above Create agent, and removing the one dux cannot place says so with no branch box; Delete project counts only dux's worktrees that go, names in yellow the person's worktree and dux's holding another as staying and in red whose uncommitted files go; Delete agent of an agent in the person's worktree has no box and says it stays; nothing overflows.",
  async run(ctx, H) {
    ctx.after(async () => {
      const left = (await H.lib.agents())[AGENT]
      if (left) {
        await H.lib.api("DELETE", `/api/v1/sessions/${left.id}?delete_worktree=false&force_connected=true`)
        await H.until(async () => !(await H.lib.agents())[AGENT], `agent ${AGENT} to be deleted`, { timeout: 20000 })
      }
      H.lib.containerSh(
        `for path in ${MINE}/retry-budget ${MINE}/${AGENT} ${MINE}/loose ${MINE}/gone ${INNER}; do
           git -C ${REPO} worktree remove --force "$path" 2>/dev/null || true
         done
         rm -rf ${MINE}
         git -C ${REPO} worktree prune
         for branch in checks-own-free ${AGENT_BRANCH} checks-own-gone checks-inner; do
           if git -C ${REPO} rev-parse --verify --quiet "refs/heads/$branch" >/dev/null; then git -C ${REPO} branch -q -D -- "$branch"; fi
         done`,
      )
    })
    H.lib.containerSh(
      `mkdir -p ${MINE}
       git -C ${REPO} worktree add -q -b checks-own-free ${MINE}/retry-budget
       git -C ${REPO} worktree add -q -b ${AGENT_BRANCH} ${MINE}/${AGENT}
       git -C ${REPO} worktree add -q --detach ${MINE}/loose
       git -C ${REPO} worktree add -q -b checks-own-gone ${MINE}/gone
       rm -rf ${MINE}/gone
       git -C ${REPO} worktree add -q -b checks-inner ${INNER}
       test -n "$(git -C ${DUX_WORKTREES}/${DIRTY} status --porcelain)" || echo dirty > ${DUX_WORKTREES}/${DIRTY}/checks-dirty.txt`,
    )
    const project = await H.lib.project(REPO)
    await H.lib.createAgent({
      kind: "from_worktree",
      project_id: project.id,
      worktree_path: `${MINE}/${AGENT}`,
      name: AGENT,
    })
    const agentHash = H.agentHash(await H.agentId(AGENT))
    const managed = (await H.lib.get("/api/v1/sessions")).filter(
      (s) => s.workspace && s.workspace.kind === "managed" && s.workspace.project_id === project.id,
    ).length
    // Every managed agent's worktree goes but the one holding the worktree dux cannot place.
    const going = managed - 1

    for (const [kind, size, what, takeOver] of [
      ["computer", {}, "a computer", false],
      ["phone", { width: PHONE_WIDTH }, `a ${PHONE_WIDTH}-wide phone`, true],
    ]) {
      const dev = await H.device(ctx, kind, size)
      await dev.page.evaluateOnNewDocument(`window.__readDialog = ${readDialog.toString()}`)
      await manager(H, dev, what)
      await deleteProject(H, dev, what, agentHash, going, takeOver)
    }
  },
}
