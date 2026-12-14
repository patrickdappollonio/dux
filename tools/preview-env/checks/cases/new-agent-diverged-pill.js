// New agent in a project whose leading branch and origin's copy have each moved
// on, with uncommitted changes in its checkout: ticking "Copy uncommitted
// changes" shows a warning pill saying the agent will start behind origin, and
// unticking it takes the pill away.
const PROJECT = "demo-api"
const REPO = `/repos/${PROJECT}`
const FILE = "checks-copy-me.txt"
const LOCAL_SUBJECT = "checks: local moved on"

// The warning pill the form shows, as its sentence; null when there is none.
const pillOf = (page) =>
  page.evaluate(() => {
    const dialog = [...document.querySelectorAll('[role="dialog"]')].at(-1)
    const pill = dialog && [...dialog.querySelectorAll('[role="status"]')].find((p) => p.getBoundingClientRect().height > 0)
    return pill ? pill.textContent.replace(/\s+/g, " ").trim() : null
  })

const boxOf = (page) =>
  page.evaluate(() => {
    const dialog = [...document.querySelectorAll('[role="dialog"]')].at(-1)
    const box = dialog && [...dialog.querySelectorAll('[role="checkbox"]')].find((b) => /Copy uncommitted changes/.test(b.closest("label,div")?.textContent || ""))
    return box ? { ticked: box.getAttribute("aria-checked") === "true" } : null
  })

module.exports = {
  protects:
    "In a project whose leading branch and origin's copy have each moved on and whose checkout has uncommitted changes, New agent shows a warning pill saying the agent starts from the local branch behind origin while Copy uncommitted changes is ticked, and none once it is unticked.",
  async run(ctx, H) {
    const branch = H.lib.containerSh(`git -C ${REPO} symbolic-ref --quiet --short HEAD`).trim()
    const origin = `refs/remotes/origin/${branch}`
    H.expect(
      H.lib.containerSh(`git -C ${REPO} for-each-ref ${origin}`).trim() === "",
      `${PROJECT} should start with no recorded copy of origin's ${branch}; it has one`,
    )
    // The undo is registered before the setup, so an interrupt between the two
    // still puts the project back.
    ctx.after(() =>
      H.lib.containerSh(
        `rm -f ${REPO}/${FILE}
         git -C ${REPO} update-ref -d ${origin}
         if [ "$(git -C ${REPO} log -1 --format=%s)" = '${LOCAL_SUBJECT}' ]; then git -C ${REPO} reset -q --soft HEAD~1; fi`,
      ),
    )
    const git = `git -C ${REPO} -c user.name=checks -c user.email=checks@example.invalid`
    H.lib.containerSh(
      `${git} commit -q --allow-empty -m '${LOCAL_SUBJECT}'
       ${git} update-ref ${origin} "$(${git} commit-tree 'HEAD~1^{tree}' -p 'HEAD~1' -m 'checks: origin moved on')"
       printf 'uncommitted\\n' > ${REPO}/${FILE}`,
    )

    const dev = await H.device(ctx, "computer")
    await H.goto(dev, "")
    await H.press(dev, { name: "^New agent…$", selector: "button" })
    await H.waitForDialog(dev, "^New agent$")
    await H.press(dev, { name: `^${PROJECT}$`, selector: "button", within: H.DIALOG })
    await H.waitForDialog(dev, `^New agent in ${PROJECT}$`)

    const box = await H.until(() => boxOf(dev.page), "the form to offer Copy uncommitted changes")
    if (box.ticked) await H.press(dev, { name: "^Copy uncommitted changes", selector: '[role="checkbox"]', within: H.DIALOG })
    H.expect(!(await boxOf(dev.page)).ticked, "Copy uncommitted changes should be unticked before the check ticks it")
    H.expect((await pillOf(dev.page)) === null, `with the copy box unticked the form should show no warning pill; it shows "${await pillOf(dev.page)}"`)

    await H.press(dev, { name: "^Copy uncommitted changes", selector: '[role="checkbox"]', within: H.DIALOG })
    const pill = await H.until(() => pillOf(dev.page), "the warning pill to appear once the copy box is ticked")
    H.expect(
      /start from the local/.test(pill) && /behind origin/.test(pill) && new RegExp(branch).test(pill),
      `the pill should say the agent starts from the local ${branch} behind origin; it reads "${pill}"`,
    )

    await H.press(dev, { name: "^Copy uncommitted changes", selector: '[role="checkbox"]', within: H.DIALOG })
    await H.until(async () => ((await pillOf(dev.page)) === null ? true : null), "the pill to go once the copy box is unticked")
  },
}
