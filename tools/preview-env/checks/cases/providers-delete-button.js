// The visible Delete button in the Providers dialog: a deletable selected
// provider has one in the bottom bar on a computer and on a phone, a provider
// dux ships does not, the phone's list step does not, and it deletes after its
// confirmation.

const CUSTOM_NAME = "checks-delete-button"
const FAKE_CMD = "/usr/local/bin/fake-agent"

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
    () => document.querySelectorAll('[role="dialog"] [role="option"]').length > 0,
    "the providers list to load",
  )
  await H.frames(dev.page)
}

async function selectProviderRow(H, dev, name) {
  const pos = await H.waitFor(
    dev.page,
    (want) => {
      const dialog = [...document.querySelectorAll('[role="dialog"]')].at(-1)
      if (!dialog) return null
      const row = [...dialog.querySelectorAll('[role="option"]')].find(
        (opt) => opt.querySelector("div > div > span:last-child")?.textContent?.trim() === want,
      )
      if (!row) return null
      row.scrollIntoView({ block: "nearest" })
      const r = row.getBoundingClientRect()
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

async function hasDeleteButton(H, dev) {
  const dialog = await H.topDialog(dev.page)
  return Boolean(dialog && dialog.buttons.some((button) => button.name === "Delete…"))
}

async function addNamedProvider(H, dev) {
  await H.press(dev, { name: "^New$", selector: "button", within: H.DIALOG })
  await fillLabeledField(H, dev, "Name", CUSTOM_NAME)
  await fillLabeledField(H, dev, "Command", FAKE_CMD)
}

async function confirmDeleteAndWait(H, dev) {
  await H.press(dev, { name: "^Delete…$", selector: "button", within: H.DIALOG })
  await H.waitForDialog(dev, "^Delete this provider\\?$")
  await H.press(dev, { name: "^Delete$", selector: "button", within: H.DIALOG })
  await H.waitForDialogGone(dev, "^Delete this provider\\?$", "Delete this provider?")
  await H.waitFor(
    dev.page,
    (want) => {
      const dialog = [...document.querySelectorAll('[role="dialog"]')].at(-1)
      const rows = [...(dialog?.querySelectorAll('[role="option"]') || [])].map((row) =>
        (row.textContent || "").replace(/\s+/g, " ").trim(),
      )
      return rows.some((text) => text.includes(want))
        ? { ok: false, seen: JSON.stringify(rows) }
        : true
    },
    `the provider row "${CUSTOM_NAME}" to be gone`,
    { arg: CUSTOM_NAME },
  )
}

async function closeAndDiscardIfAsked(H, dev) {
  await H.press(dev, { name: "^Cancel$", selector: "button", within: H.DIALOG })
  await H.frames(dev.page)
  const top = await H.topDialog(dev.page)
  if (top && /Discard unsaved changes\?/.test(top.name)) {
    await H.press(dev, { name: "^Discard changes$", selector: "button", within: H.DIALOG })
  }
  await H.waitForNoDialog(dev, "Providers after the draft delete")
}

module.exports = {
  protects:
    "A deletable provider has a visible Delete… button in the Providers dialog's bottom bar on a computer and on a phone, the phone's list step and a provider dux ships do not, and it deletes after the confirmation.",
  async run(ctx, H) {
    const snapshot = await H.lib.get("/api/v1/providers")
    const shipped = snapshot.providers.find((provider) => provider.built_in)?.name
    H.expect(shipped, "the providers list should name at least one provider dux ships")

    const desk = await H.device(ctx, "computer")
    await H.goto(desk, H.agentHash(await H.agentId("refactor-cache")))
    await H.drive(desk)
    await openProvidersFromMenu(H, desk)

    await selectProviderRow(H, desk, shipped)
    H.expect(
      !(await hasDeleteButton(H, desk)),
      `a provider dux ships ("${shipped}") should not offer Delete… in the bottom bar`,
    )

    await addNamedProvider(H, desk)
    H.expect(
      await hasDeleteButton(H, desk),
      `the selected provider "${CUSTOM_NAME}" should offer Delete… in the bottom bar`,
    )
    await confirmDeleteAndWait(H, desk)
    await closeAndDiscardIfAsked(H, desk)

    const phone = await H.device(ctx, "phone")
    await H.goto(phone, "")
    await openProvidersFromMenu(H, phone)

    H.expect(
      !(await hasDeleteButton(H, phone)),
      "on a phone the list step, where no provider is open, should not offer Delete…",
    )

    await addNamedProvider(H, phone)
    H.expect(
      await hasDeleteButton(H, phone),
      `on a phone the open provider "${CUSTOM_NAME}" should offer Delete… in the bottom bar`,
    )
    await confirmDeleteAndWait(H, phone)
    await H.waitForDialog(phone, "^Providers$")
    H.expect(
      !(await hasDeleteButton(H, phone)),
      "after a delete returns to the phone's list step, Delete… should be absent again",
    )
    await closeAndDiscardIfAsked(H, phone)
  },
}
