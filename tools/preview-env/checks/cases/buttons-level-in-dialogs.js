// A button beside another control is as tall as it: the list dialogs' New
// beside their search field, the buttons of a form's bottom bar, and the pull
// requests dialog's Sort beside its view tabs, on a computer, a phone, a
// computer-width window under a finger and a phone-width window with a mouse.
const { AGENT } = require("../dialogs.js")
const { eachDevice, openConfiguration } = require("../buttons.js")

// The heights of a dialog's New button and of the search field in its row.
function newBesideSearch() {
  const dialog = [...document.querySelectorAll('[role="dialog"]')].at(-1)
  const button = dialog && [...dialog.querySelectorAll("button")].find((b) => window.__checkNameOf(b) === "New" && b.getBoundingClientRect().width > 0)
  if (!button) return { ok: false, seen: "no New button in the dialog" }
  const field = button.parentElement.querySelector("label:has(input)")
  if (!field) return { ok: false, seen: "no search field beside New" }
  return { button: button.getBoundingClientRect().height, field: field.getBoundingClientRect().height }
}

// The heights of the buttons in the top dialog's bottom bar.
function bottomBar() {
  const dialog = [...document.querySelectorAll('[role="dialog"]')].at(-1)
  const footer = dialog && dialog.querySelector('[data-slot="modal-footer"]')
  if (!footer) return { ok: false, seen: "no bottom bar in the dialog" }
  const buttons = [...footer.querySelectorAll("button,a")].filter((b) => b.getBoundingClientRect().width > 0)
  if (buttons.length < 2) return { ok: false, seen: `${buttons.length} button(s) in the bottom bar` }
  return buttons.map((b) => ({ name: window.__checkNameOf(b), height: b.getBoundingClientRect().height }))
}

// The heights of the pull requests dialog's Sort and of the view tabs beside it.
function sortBesideTabs() {
  const dialog = [...document.querySelectorAll('[role="dialog"]')].at(-1)
  const sort = dialog && [...dialog.querySelectorAll("button")].find((b) => window.__checkNameOf(b) === "Sort pull requests")
  const tabs = dialog && dialog.querySelector('[role="tablist"]')
  if (!sort || !tabs) return { ok: false, seen: `Sort ${sort ? "found" : "missing"}, tabs ${tabs ? "found" : "missing"}` }
  return { sort: sort.getBoundingClientRect().height, tabs: tabs.getBoundingClientRect().height }
}

async function closeDialog(H, dev, what) {
  await dev.page.keyboard.press("Escape")
  await H.waitForNoDialog(dev, what)
}

module.exports = {
  protects:
    "In the Macros and Providers dialogs New is as tall as the search field beside it, Rename agent's bottom-bar buttons share one height, and in the pull requests dialog Sort is as tall as the view tabs beside it, on a computer, a phone, a computer-width window under a finger and a phone-width window with a mouse.",
  async run(ctx, H) {
    const id = await H.agentId(AGENT)
    await eachDevice(ctx, H, async (dev) => {
      for (const [item, title] of [
        ["Edit macros…", "Macros"],
        ["Edit agent providers…", "Providers"],
      ]) {
        await openConfiguration(H, dev, item)
        await H.waitForDialog(dev, `^${title}$`)
        const at = await H.waitFor(dev.page, newBesideSearch, `New beside the search field in ${title}`)
        H.expect(
          H.near(at.button, at.field, 0.5),
          `on ${dev.what}, ${title}'s New should be as tall as the search field beside it (${at.field}px); it is ${at.button}px`,
        )
        await closeDialog(H, dev, title)
      }

      await H.goto(dev, H.agentHash(id))
      await H.drive(dev)
      await H.paneMenu(dev, "^Rename agent…$")
      await H.waitForDialog(dev, "^Rename agent$")
      const bar = await H.waitFor(dev.page, bottomBar, "the bottom bar of Rename agent")
      H.expect(
        bar.every((b) => H.near(b.height, bar[0].height, 0.5)),
        `on ${dev.what}, the buttons of Rename agent's bottom bar should share one height; they measure ${bar.map((b) => `${b.name} ${b.height}px`).join(", ")}`,
      )
      await closeDialog(H, dev, "Rename agent")

      await H.paneMenu(dev, "^Pull requests…$")
      await H.waitForDialog(dev, "Pull requests")
      const sort = await H.waitFor(dev.page, sortBesideTabs, "Sort beside the view tabs")
      H.expect(
        H.near(sort.sort, sort.tabs, 0.5),
        `on ${dev.what}, the pull requests dialog's Sort should be as tall as the view tabs beside it (${sort.tabs}px); it is ${sort.sort}px`,
      )
      await closeDialog(H, dev, "the pull requests dialog")
    })
  },
}
