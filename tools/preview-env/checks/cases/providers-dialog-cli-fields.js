// The CLI, Conversations and Codex hook choices of the Providers dialog: what is
// chosen is saved, off and on, shown again when the provider is opened, and the
// Codex hook shows only while the provider runs Codex, by choice or by its command's name.
const { fillLabeledField, openProvidersFromMenu, selectProviderRow } = require("../providersDialog.js")

const CONFIG = "/data/dux/config.toml"
// Same backup path `run.js` checks and restores if a run is interrupted.
const BACKUP = "/data/checks-config.toml.orig"
const NAME = "checks-wrapper"
// A wrapper script of another name than any CLI dux knows.
const COMMAND = "/usr/local/bin/fake-agent"

// What the open form shows of the three choices: the CLI's words, the checked
// option of each choice, and whether the Codex hook is there at all.
function readChoices(page) {
  return page.evaluate(() => {
    const dialog = [...document.querySelectorAll('[role="dialog"]')].at(-1)
    const named = (name) =>
      [...dialog.querySelectorAll('[role="combobox"],[role="radiogroup"]')].find((el) => window.__checkNameOf(el) === name)
    const checked = (group) =>
      group ? [...group.querySelectorAll('[role="radio"]')].find((r) => r.getAttribute("aria-checked") === "true")?.textContent.trim() ?? null : undefined
    const cli = named("CLI")
    return {
      cli: cli ? (cli.querySelector('[data-slot="select-value"]') ?? cli).textContent.trim() : null,
      conversations: checked(named("Conversations")),
      hook: checked(named("Codex hook")),
    }
  })
}

const sayChoices = (c) => `CLI "${c.cli}", Conversations "${c.conversations}", Codex hook ${c.hook ? `"${c.hook}"` : "absent"}`

async function expectChoices(H, dev, want, when) {
  const now = await H.until(
    async () => {
      const read = await readChoices(dev.page)
      return JSON.stringify(read) === JSON.stringify(want) ? read : null
    },
    `the form to show ${sayChoices(want)}`,
    { timeout: 3000 },
  ).catch(async () => H.fail(`${when} the form should show ${sayChoices(want)}; it shows ${sayChoices(await readChoices(dev.page))}`))
  return now
}

async function restoreConfig(H) {
  const restored = H.lib.containerSh(
    `if [ -e ${BACKUP} ]; then cp ${BACKUP} ${CONFIG} && rm ${BACKUP} && echo restored; fi`,
  )
  if (!restored.trim()) return
  await H.lib.api("POST", "/api/v1/config/reload")
  await H.until(
    async () => !(await H.lib.get("/api/v1/providers")).providers.some((p) => p.name === NAME),
    `the provider ${NAME} to leave after the config was put back`,
    { timeout: 10000 },
  )
}

module.exports = {
  protects:
    "In the Providers dialog the CLI a command runs, whether its tabs keep their conversations and the Codex hook are saved as chosen, off and on, and shown again when the provider is opened, and the Codex hook is there while the provider runs Codex, chosen or by its command's name, and nowhere else.",
  async run(ctx, H) {
    ctx.after(() => restoreConfig(H))
    H.lib.containerSh(`test -e ${BACKUP} || cp ${CONFIG} ${BACKUP}`)

    const dev = await H.device(ctx, "computer")
    await H.goto(dev, "")
    await openProvidersFromMenu(H, dev)
    await H.press(dev, { name: "^New$", selector: "button", within: H.DIALOG })
    await fillLabeledField(H, dev, "Name", NAME)
    await fillLabeledField(H, dev, "Command", COMMAND)
    await expectChoices(
      H,
      dev,
      { cli: "By the command's name", conversations: "Each tab keeps its own", hook: undefined },
      "for a new provider whose command is not a CLI dux knows,",
    )

    await H.press(dev, { name: "^CLI$", selector: '[role="combobox"]', within: H.DIALOG })
    await H.press(dev, { name: "^Codex$", selector: '[role="option"]' })
    await expectChoices(
      H,
      dev,
      { cli: "Codex", conversations: "Each tab keeps its own", hook: "Passed to Codex" },
      "after choosing Codex as the CLI,",
    )
    await H.press(dev, { name: "^As configured$", selector: '[role="radio"]', within: H.DIALOG })
    await H.press(dev, { name: "^Not passed$", selector: '[role="radio"]', within: H.DIALOG })
    await expectChoices(
      H,
      dev,
      { cli: "Codex", conversations: "As configured", hook: "Not passed" },
      "after choosing As configured and Not passed,",
    )
    await H.press(dev, { name: "^Save$", selector: "button", within: H.DIALOG })
    await H.waitForNoDialog(dev, "Providers after Save")
    await H.dismissOwnToasts(dev, "provider save toast")

    const saved = (await H.lib.get("/api/v1/providers")).providers.find((p) => p.name === NAME)
    H.expect(saved, `Save should add the provider ${NAME}; the server lists none of that name`)
    H.expect(
      saved.settings.cli === "codex" && saved.settings.track_conversations === false && saved.settings.approval_hook === false,
      `Save should keep cli "codex", track_conversations false and approval_hook false for ${NAME}; the server holds ${JSON.stringify({ cli: saved.settings.cli, track_conversations: saved.settings.track_conversations, approval_hook: saved.settings.approval_hook })}`,
    )

    await openProvidersFromMenu(H, dev)
    await selectProviderRow(H, dev, NAME)
    await expectChoices(
      H,
      dev,
      { cli: "Codex", conversations: "As configured", hook: "Not passed" },
      `opening ${NAME} again,`,
    )

    // The same provider, now with both turned on.
    await H.press(dev, { name: "^Each tab keeps its own$", selector: '[role="radio"]', within: H.DIALOG })
    await H.press(dev, { name: "^Passed to Codex$", selector: '[role="radio"]', within: H.DIALOG })
    await expectChoices(
      H,
      dev,
      { cli: "Codex", conversations: "Each tab keeps its own", hook: "Passed to Codex" },
      "after choosing Each tab keeps its own and Passed to Codex,",
    )
    await H.press(dev, { name: "^Save$", selector: "button", within: H.DIALOG })
    await H.waitForNoDialog(dev, "Providers after the second Save")
    await H.dismissOwnToasts(dev, "provider save toast")
    const saidYes = (await H.lib.get("/api/v1/providers")).providers.find((p) => p.name === NAME)
    H.expect(
      saidYes?.settings.cli === "codex" && saidYes.settings.track_conversations === true && saidYes.settings.approval_hook === true,
      `Save should keep cli "codex", track_conversations true and approval_hook true for ${NAME}; the server holds ${JSON.stringify(saidYes && { cli: saidYes.settings.cli, track_conversations: saidYes.settings.track_conversations, approval_hook: saidYes.settings.approval_hook })}`,
    )
    await openProvidersFromMenu(H, dev)
    await selectProviderRow(H, dev, NAME)
    await expectChoices(
      H,
      dev,
      { cli: "Codex", conversations: "Each tab keeps its own", hook: "Passed to Codex" },
      `opening ${NAME} after it was saved with both on,`,
    )

    // A command named codex, with the CLI left to the command's name, is Codex too.
    await H.press(dev, { name: "^CLI$", selector: '[role="combobox"]', within: H.DIALOG })
    await H.press(dev, { name: "^By the command's name$", selector: '[role="option"]' })
    await fillLabeledField(H, dev, "Command", "codex")
    await expectChoices(
      H,
      dev,
      { cli: "By the command's name", conversations: "Each tab keeps its own", hook: "Passed to Codex" },
      "for a command named codex with the CLI left on the command's name,",
    )

    // The hook belongs to Codex alone: another CLI takes it off the form.
    await H.press(dev, { name: "^CLI$", selector: '[role="combobox"]', within: H.DIALOG })
    await H.press(dev, { name: "^Claude$", selector: '[role="option"]' })
    await expectChoices(
      H,
      dev,
      { cli: "Claude", conversations: "Each tab keeps its own", hook: undefined },
      "after choosing Claude as the CLI,",
    )
  },
}
