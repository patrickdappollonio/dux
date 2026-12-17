// What the checks of the Providers dialog share: opening it from the Configuration
// menu, choosing a provider's row, and typing into a field by its label.

async function openProvidersFromMenu(H, dev) {
  await H.press(dev, { name: dev.phone ? "^Menu$" : "^Settings$", selector: "button" })
  if (dev.phone) {
    await H.press(dev, { name: "^Configuration$", selector: "button,[role=menuitem]" })
    await H.press(dev, { name: "^Edit agent providers…$", selector: "button,[role=menuitem]" })
  } else {
    await H.hover(dev, { name: "^Configuration$", selector: "[role=menuitem]" })
    await H.waitFor(
      dev.page,
      () =>
        [...document.querySelectorAll('[role="menuitem"]')].some(
          (m) => /Edit agent providers…/.test(m.textContent || "") && m.getBoundingClientRect().height > 0,
        ),
      "the Configuration submenu to open",
    )
    await H.press(dev, { name: "^Edit agent providers…$", selector: "[role=menuitem]" })
  }
  await H.waitForDialog(dev, "^Providers$")
  await H.waitFor(
    dev.page,
    () => document.querySelectorAll('[role="dialog"] [role="row"]').length > 0,
    "the providers list to load",
  )
  await H.frames(dev.page)
}

async function selectProviderRow(H, dev, name) {
  // The row is found by its menu button's name, and pressed on the cell the row is named by.
  const pos = await H.waitFor(
    dev.page,
    (want) => {
      const dialog = [...document.querySelectorAll('[role="dialog"]')].at(-1)
      if (!dialog) return null
      const row = [...dialog.querySelectorAll('[role="row"]')].find((candidate) =>
        [...candidate.querySelectorAll("button")].some(
          (button) => window.__checkNameOf(button) === `Actions for ${want}`,
        ),
      )
      const named = row?.getAttribute("aria-labelledby")
      const cell = named ? document.getElementById(named) : null
      if (!cell) return null
      cell.scrollIntoView({ block: "nearest" })
      const r = cell.getBoundingClientRect()
      return r.width > 0 && r.height > 0 ? { x: r.x + r.width / 2, y: r.y + r.height / 2 } : null
    },
    `the provider row "${name}"`,
    { arg: name },
  )
  if (dev.phone) await dev.page.touchscreen.tap(pos.x, pos.y)
  else await dev.page.mouse.click(pos.x, pos.y)
  await H.frames(dev.page)
}

async function fillLabeledField(H, dev, labelPrefix, value) {
  const point = await H.waitFor(
    dev.page,
    (prefix) => {
      const dialog = [...document.querySelectorAll('[role="dialog"]')].at(-1)
      if (!dialog) return null
      const label = [...dialog.querySelectorAll("label")].find((el) =>
        el.textContent.replace(/\s+/g, " ").trim().startsWith(prefix),
      )
      const id = label?.getAttribute("for")
      const input = id ? document.getElementById(id) : null
      if (!input) return null
      input.scrollIntoView({ block: "center" })
      const r = input.getBoundingClientRect()
      return r.width > 0 && r.height > 0 ? { x: r.x + r.width / 2, y: r.y + r.height / 2 } : null
    },
    `the field labelled "${labelPrefix}"`,
    { arg: labelPrefix },
  )
  await dev.page.mouse.click(point.x, point.y)
  await dev.page.keyboard.down("Control")
  await dev.page.keyboard.press("KeyA")
  await dev.page.keyboard.up("Control")
  await dev.page.keyboard.press("Backspace")
  if (value !== "") await dev.page.keyboard.type(value)
  await H.frames(dev.page)
}

module.exports = { fillLabeledField, openProvidersFromMenu, selectProviderRow }
