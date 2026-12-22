// A close-up of the Status choice in the Providers dialog: the two ways to read
// an agent's status, and the sentence under it for the selection.
const {
  clearToasts,
  clickText,
  expectDialogOpen,
  expectVisibleText,
  goto,
  sleep,
} = require("../lib.js")

module.exports = {
  file: "providers-dialog-status.png",
  viewport: "desktop",
  async shoot(page) {
    await goto(page, "")
    await clickText(page, "Settings")
    const config = await page.evaluate(() => {
      const el = [...document.querySelectorAll('[role="menuitem"]')].find((m) =>
        /^Configuration$/i.test((m.textContent || "").trim()),
      )
      if (!el) return null
      const r = el.getBoundingClientRect()
      return { x: r.x + r.width / 2, y: r.y + r.height / 2 }
    })
    if (!config) throw new Error("Settings menu has no Configuration submenu")
    await page.mouse.move(config.x, config.y)
    await sleep(500)
    await clickText(page, "^Edit agent providers…$", "[role=menuitem]")
    await sleep(1000)
    await expectDialogOpen(page, "Providers")
    // The choice is found by its first option, whose words are its own.
    // The form is taller than the dialog, so the Status choice is scrolled to.
    await page.evaluate(() => {
      const group = (() => {
        const radio = [...document.querySelectorAll('[role="dialog"] [role="radio"]')].find((r) =>
          /As the CLI reports it/.test(r.textContent || ""),
        )
        return radio ? radio.closest('[role="radiogroup"]') : null
      })()
      if (group) group.scrollIntoView({ block: "center" })
    })
    await sleep(600)
    await clearToasts(page)
    await expectVisibleText(page, "As the CLI reports it", { what: "the first Status option" })
    await expectVisibleText(page, "From the screen", { what: "the second Status option" })
    const box = await page.evaluate(() => {
      const group = (() => {
        const radio = [...document.querySelectorAll('[role="dialog"] [role="radio"]')].find((r) =>
          /As the CLI reports it/.test(r.textContent || ""),
        )
        return radio ? radio.closest('[role="radiogroup"]') : null
      })()
      if (!group) return null
      // The label above the choice and the sentences under it belong to the
      // same form group, the nearest ancestor that also holds the text "Status".
      let el = group
      while (el.parentElement && !/^Status/.test((el.innerText || "").trim())) el = el.parentElement
      const r = el.getBoundingClientRect()
      return { x: r.x, y: r.y, width: r.width, height: r.height }
    })
    if (!box) throw new Error("providers-dialog-status: the Status choice is not in the dialog")
    return {
      x: Math.max(0, Math.round(box.x - 24)),
      y: Math.max(0, Math.round(box.y - 21)),
      width: Math.round(box.width + 48),
      height: Math.round(box.height + 45),
    }
  },
}
