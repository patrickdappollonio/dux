// The jump a list dialog offers to the entry with a problem ("Show the macro",
// "Show the provider") leads on within the dialog, so it is an outlined button
// with no underline. It shows only while the problem is on an entry that is not
// the one open, so the check starts an entry with a problem and then opens
// another.
//
// The Clone a repository dialog's "Choose an existing project" is not reached
// here: it shows only for a pull request link, which dux looks up through `gh`,
// and the preview has none. Its outline is asserted in CloneProjectDialog.test.tsx.
const { openConfiguration } = require("../buttons.js")

const DIALOGS = [
  { item: "Edit macros…", title: "Macros", jump: "Show the macro" },
  { item: "Edit agent providers…", title: "Providers", jump: "Show the provider" },
]

// A row of the dialog's list other than the one named "x", by its own label cell.
async function otherRow(page) {
  return page.evaluate(() => {
    const dialog = [...document.querySelectorAll('[role="dialog"]')].at(-1)
    const rows = dialog ? [...dialog.querySelectorAll('[role="row"]')] : []
    for (const row of rows) {
      const cell = document.getElementById(row.getAttribute("aria-labelledby") || "")
      if (!cell || cell.textContent.trim() === "x") continue
      cell.scrollIntoView({ block: "nearest" })
      const r = cell.getBoundingClientRect()
      if (r.width > 0 && r.height > 0) return { x: r.x + r.width / 2, y: r.y + r.height / 2 }
    }
    return null
  })
}

async function jumpOf(page, name) {
  return page.evaluate((wanted) => {
    const dialog = [...document.querySelectorAll('[role="dialog"]')].at(-1)
    const el = dialog && [...dialog.querySelectorAll("button,a")].find((e) => window.__checkNameOf(e) === wanted)
    if (!el) return null
    const style = getComputedStyle(el)
    return {
      tag: el.tagName.toLowerCase(),
      underlined: /underline/.test(style.textDecorationLine),
      outlined: window.__checkBorderVisible(el),
    }
  }, name)
}

module.exports = {
  protects:
    "In the Macros and Providers dialogs, the jump to the entry with a problem (Show the macro, Show the provider) is an outlined button with no underline.",
  async run(ctx, H) {
    const dev = await H.device(ctx, "computer")
    for (const d of DIALOGS) {
      await openConfiguration(H, dev, d.item)
      await H.waitForDialog(dev, `^${d.title}$`)
      await H.waitFor(dev.page, () => document.querySelectorAll('[role="dialog"] [role="row"]').length > 0, `the ${d.title} list to load`)
      // A new entry with a name and nothing else is a problem; it is open, so no jump shows yet.
      await H.press(dev, { name: "^New$", selector: "button", within: H.DIALOG })
      await H.frames(dev.page)
      await dev.page.keyboard.type("x")
      await H.frames(dev.page)
      // Opening another entry leaves the problem on one that is not open.
      const at = await H.until(() => otherRow(dev.page), `a ${d.title} entry other than the new one`)
      await dev.page.mouse.click(at.x, at.y)
      const found = await H.until(() => jumpOf(dev.page, d.jump), `"${d.jump}" to show in ${d.title}`)
      H.expect(
        found.tag === "button" && !found.underlined && found.outlined,
        `in ${d.title} "${d.jump}" should be an outlined button with no underline; it is a ${found.tag}, ${found.underlined ? "underlined" : "not underlined"}, with ${found.outlined ? "a drawn" : "no drawn"} border`,
      )
    }
  },
}
