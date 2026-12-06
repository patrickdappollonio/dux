// The Providers dialog end to end: opens from Configuration, adds a provider
// that appears in a provider menu after Save, carries a rename through to an
// agent using it, lists that agent in the delete confirm and moves it to the
// default on Save, and uses the list-then-edit steps on a phone.

const DUX_HOME = "/data/dux"
const CONFIG = `${DUX_HOME}/config.toml`
// Same backup path `run.js` checks and restores if a run is interrupted.
const BACKUP = "/data/checks-config.toml.orig"

const ADDED_NAME = "checks-cli"
const RENAMED_NAME = "checks-cli-v2"
const AGENT_NAME = "checks-provider-agent"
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

async function restoreConfig(H, originalNames) {
  const restored = H.lib.containerSh(
    `if [ -e ${BACKUP} ]; then cp ${BACKUP} ${CONFIG} && rm ${BACKUP} && echo restored; fi`,
  )
  if (!restored.trim()) return
  await H.lib.api("POST", "/api/v1/config/reload")
  await H.until(
    async () => {
      const snap = await H.lib.get("/api/v1/providers")
      const names = snap.providers.map((p) => p.name)
      return (
        !names.includes(ADDED_NAME) &&
        !names.includes(RENAMED_NAME) &&
        originalNames.every((name) => names.includes(name))
      )
    },
    "the restored providers config to reload",
    { timeout: 10000 },
  )
}

module.exports = {
  protects:
    "The Providers dialog opens from the Configuration menu, adds a custom provider that appears in the provider menu after Save, carries a rename through to an agent using it, lists that agent in the delete confirmation and moves it to the default on Save, and uses the list-then-edit steps on a phone.",
  async run(ctx, H) {
    const beforeSnap = await H.lib.get("/api/v1/providers")
    const originalNames = beforeSnap.providers.map((p) => p.name)
    const defaultProvider = beforeSnap.default_provider
    let tempAgentId = null

    ctx.after(async () => {
      if (tempAgentId) {
        await H.lib.api("DELETE", `/api/v1/sessions/${tempAgentId}?force_connected=true`).catch(() => {})
      }
      await restoreConfig(H, originalNames)
    })
    H.lib.containerSh(`test -e ${BACKUP} || cp ${CONFIG} ${BACKUP}`)

    // Computer: open from Configuration, add a provider, save, and see it in a provider menu.
    const desk = await H.device(ctx, "computer")
    await H.goto(desk, H.agentHash(await H.agentId("refactor-cache")))
    await H.drive(desk)

    await openProvidersFromMenu(H, desk)
    await H.press(desk, { name: "^New$", selector: "button", within: H.DIALOG })
    await fillLabeledField(H, desk, "Name", ADDED_NAME)
    await fillLabeledField(H, desk, "Command", FAKE_CMD)
    await fillLabeledField(H, desk, "Arguments (optional)", '--model "my model"')
    await H.press(desk, { name: "^Save$", selector: "button", within: H.DIALOG })
    await H.waitForNoDialog(desk, "Providers after adding a provider")
    await H.until(
      async () => (await H.liveToasts(desk.page)).length > 0,
      "the save confirmation toast",
      { timeout: 4000 },
    )
    await H.dismissOwnToasts(desk, "provider save toast")

    await H.press(desk, { name: "^Choose provider for the new agent tab$", selector: "button" })
    const menuProviders = await H.waitFor(
      desk.page,
      () => {
        const menu = [...document.querySelectorAll('[role="menu"]')].find(
          (m) => m.getBoundingClientRect().height > 0,
        )
        if (!menu) return null
        return [...menu.querySelectorAll('[role="menuitem"]')].map((i) => window.__checkNameOf(i))
      },
      "the new-tab provider menu to open",
    )
    H.expect(
      menuProviders.includes(ADDED_NAME),
      `the new-tab provider menu should list "${ADDED_NAME}" after Save; it lists ${JSON.stringify(menuProviders)}`,
    )
    await desk.page.keyboard.press("Escape")
    await H.frames(desk.page)

    // Rename the provider while an agent uses it and verify the agent follows.
    await H.lib.api("POST", "/api/v1/sessions", {
      kind: "standalone_new_folder",
      name: AGENT_NAME,
      provider: ADDED_NAME,
    })
    const created = await H.until(
      async () => {
        const list = await H.lib.get("/api/v1/sessions")
        const found = list.find((s) => s.title === AGENT_NAME)
        return found && found.tabs.length > 0 && found.tabs[0].has_live_process ? found : null
      },
      `${AGENT_NAME} to start on ${ADDED_NAME}`,
      { timeout: 15000 },
    )
    tempAgentId = created.id

    await openProvidersFromMenu(H, desk)
    await selectProviderRow(H, desk, ADDED_NAME)
    await fillLabeledField(H, desk, "Name", RENAMED_NAME)
    const hasFollowNote = await desk.page.evaluate(() => {
      const dialog = [...document.querySelectorAll('[role="dialog"]')].at(-1)
      return Boolean(dialog && dialog.textContent.includes("everything using it follows the new name"))
    })
    H.expect(
      hasFollowNote,
      `renaming in-use "${ADDED_NAME}" should show the note that everything using it follows the new name`,
    )
    await H.press(desk, { name: "^Save$", selector: "button", within: H.DIALOG })
    await H.waitForNoDialog(desk, "Providers after renaming")
    await H.dismissOwnToasts(desk, "provider rename toast")

    const afterRename = (await H.lib.get("/api/v1/sessions")).find((s) => s.id === tempAgentId)
    H.expect(
      afterRename && afterRename.provider === RENAMED_NAME && afterRename.tabs[0]?.provider === RENAMED_NAME,
      `renaming "${ADDED_NAME}" to "${RENAMED_NAME}" should move ${AGENT_NAME} onto "${RENAMED_NAME}"; got provider="${afterRename?.provider}", tab="${afterRename?.tabs[0]?.provider}"`,
    )
    await H.goto(desk, H.agentHash(tempAgentId))
    await H.drive(desk)
    const headerText = await desk.page.evaluate(
      () => document.querySelector("header")?.textContent?.replace(/\s+/g, " ").trim() || "",
    )
    H.expect(
      headerText.includes(RENAMED_NAME),
      `${AGENT_NAME}'s pane header should show "${RENAMED_NAME}"; header reads "${headerText}"`,
    )

    // Delete the in-use provider: confirm lists the agent as a chip, and Save moves it to the default.
    await openProvidersFromMenu(H, desk)
    await selectProviderRow(H, desk, RENAMED_NAME)
    await H.press(desk, { name: `^Actions for ${RENAMED_NAME}$`, selector: "button", within: H.DIALOG })
    await H.press(desk, { name: "^Delete…$", selector: "[role=menuitem]" })
    await H.waitForDialog(desk, "^Delete this provider\\?$")

    const confirmFocus = await H.focused(desk.page)
    H.expect(
      confirmFocus.name === "Cancel",
      `Delete this provider? should focus Cancel on open; focus is on ${confirmFocus.what}`,
    )
    const confirmInfo = await desk.page.evaluate(() => {
      const dialog = [...document.querySelectorAll('[role="dialog"]')].at(-1)
      return {
        text: dialog.textContent.replace(/\s+/g, " ").trim(),
        chips: [...dialog.querySelectorAll('[data-slot="inline-code"]')].map((c) => c.textContent.trim()),
      }
    })
    H.expect(
      confirmInfo.chips.includes(AGENT_NAME) && confirmInfo.chips.includes(defaultProvider),
      `Delete confirm should list "${AGENT_NAME}" and default "${defaultProvider}" as chips; chips were ${JSON.stringify(confirmInfo.chips)}`,
    )
    await H.press(desk, { name: "^Delete$", selector: "button", within: H.DIALOG })
    await H.waitForDialogGone(desk, "^Delete this provider\\?$", "Delete this provider?")
    await H.press(desk, { name: "^Save$", selector: "button", within: H.DIALOG })
    await H.waitForNoDialog(desk, "Providers after deleting")
    await H.dismissOwnToasts(desk, "provider delete toast")

    const afterDelete = (await H.lib.get("/api/v1/sessions")).find((s) => s.id === tempAgentId)
    H.expect(
      afterDelete && afterDelete.provider === defaultProvider,
      `deleting "${RENAMED_NAME}" should move ${AGENT_NAME} to "${defaultProvider}"; got "${afterDelete?.provider}"`,
    )
    const finalProviders = (await H.lib.get("/api/v1/providers")).providers.map((p) => p.name)
    H.expect(
      !finalProviders.includes(RENAMED_NAME),
      `"${RENAMED_NAME}" should be removed after Save; server still lists ${JSON.stringify(finalProviders)}`,
    )

    // Remove the temporary agent before the phone step.
    await H.lib.api("DELETE", `/api/v1/sessions/${tempAgentId}?force_connected=true`)
    tempAgentId = null

    // Phone: list step first, then edit step with Back to all providers.
    const phone = await H.device(ctx, "phone")
    await H.goto(phone, "")
    await openProvidersFromMenu(H, phone)

    const phoneList = await phone.page.evaluate(() => {
      const dialog = [...document.querySelectorAll('[role="dialog"]')].at(-1)
      const list = dialog?.querySelector('[role="treegrid"]')
      const hasCommand = [...(dialog?.querySelectorAll("label") || [])].some(
        (l) => l.textContent.trim() === "Command",
      )
      return {
        hasList: Boolean(list && list.getBoundingClientRect().height > 0),
        hasCommand,
        overflowsX: Boolean(dialog && dialog.scrollWidth > dialog.clientWidth + 1),
      }
    })
    H.expect(
      phoneList.hasList && !phoneList.hasCommand && !phoneList.overflowsX,
      `on a phone Providers should open on the list step without the form or horizontal overflow; got ${JSON.stringify(phoneList)}`,
    )

    await selectProviderRow(H, phone, "claude")
    const editDialog = await H.waitForDialog(phone, "^Edit provider$")
    const phoneEdit = await phone.page.evaluate(() => {
      const dialog = [...document.querySelectorAll('[role="dialog"]')].at(-1)
      const hasBack = [...(dialog?.querySelectorAll("button") || [])].some(
        (b) => window.__checkNameOf(b) === "Back to all providers",
      )
      const hasCommand = [...(dialog?.querySelectorAll("label") || [])].some(
        (l) => l.textContent.trim() === "Command",
      )
      return {
        hasBack,
        hasCommand,
        overflowsX: Boolean(dialog && dialog.scrollWidth > dialog.clientWidth + 1),
      }
    })
    H.expect(
      phoneEdit.hasBack && phoneEdit.hasCommand && !phoneEdit.overflowsX,
      `on a phone tapping a provider should open "${editDialog.name}" with Back to all providers, the form, and no horizontal overflow; got ${JSON.stringify(phoneEdit)}`,
    )

    await H.press(phone, { name: "^Back to all providers$", selector: "button", within: H.DIALOG })
    await H.waitForDialog(phone, "^Providers$")
    await H.press(phone, { name: "^Close$", selector: "button", within: H.DIALOG })
    await H.waitForNoDialog(phone, "phone Providers on Close")
  },
}
