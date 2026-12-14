// A provider whose command is not installed carries a warning icon beside its
// name wherever a provider is chosen, and pointing at the icon says why. The
// preview has no copilot or grok command; claude is installed. The two places
// are the choose-provider menu beside a tab strip's + and a tab's Change
// provider submenu.
const AGENT = "refactor-cache"
const MISSING = "copilot"
const INSTALLED = "claude"

// The menu item for a provider, with the warning icon inside it when it has one.
const itemOf = (provider) => (page) =>
  page.evaluate((name) => {
    const item = [...document.querySelectorAll('[role="menuitem"]')].find(
      (el) => el.getBoundingClientRect().height > 0 && el.textContent.trim().startsWith(name) && !/…/.test(el.textContent),
    )
    if (!item) return null
    const icon = item.querySelector('[role="img"]')
    return { warning: icon ? window.__checkNameOf(icon) : null }
  }, provider)

async function checkMenu(H, dev, where) {
  const missing = await H.until(() => itemOf(MISSING)(dev.page), `${where} to list ${MISSING}`)
  H.expect(
    missing.warning && /copilot/.test(missing.warning) && /not installed/.test(missing.warning),
    `in ${where} ${MISSING} should carry a warning icon saying it is not installed; its icon reads ${JSON.stringify(missing.warning)}`,
  )
  const installed = await itemOf(INSTALLED)(dev.page)
  H.expect(installed !== null, `${where} should list ${INSTALLED}`)
  H.expect(installed.warning === null, `in ${where} ${INSTALLED}, which is installed, should carry no warning icon; it has one reading "${installed.warning}"`)

  // Pointed at, the icon opens the sentence with the way to install it.
  await H.hover(dev, { name: "not installed", selector: '[role="menuitem"] [role="img"]' })
  const tip = await H.until(
    () =>
      dev.page.evaluate(() => {
        const t = [...document.querySelectorAll('[role="tooltip"],[data-slot="tooltip-content"]')].find(
          (el) => el.getBoundingClientRect().height > 0,
        )
        return t ? t.textContent.replace(/\s+/g, " ").trim() : null
      }),
    `the warning's tooltip to open on ${MISSING}'s icon in ${where}`,
  )
  H.expect(/Install it with/.test(tip), `the tooltip on ${MISSING}'s icon in ${where} should say how to install it; it reads "${tip}"`)
}

module.exports = {
  protects:
    "A provider that is not installed shows a warning icon beside its name in the menu that chooses a new tab's provider and in a tab's Change provider submenu, an installed one shows none, and pointing at the icon opens a tooltip saying how to install it.",
  async run(ctx, H) {
    const dev = await H.device(ctx, "computer")
    await H.goto(dev, H.agentHash(await H.agentId(AGENT)))
    await H.drive(dev)

    await H.press(dev, { name: "^Choose provider for the new agent tab$", selector: "button" })
    await checkMenu(H, dev, "the choose-provider menu beside the +")
    await dev.page.keyboard.press("Escape")
    await H.until(
      () => dev.page.evaluate(() => ![...document.querySelectorAll('[role="menu"]')].some((m) => m.getBoundingClientRect().height > 0)),
      "the menu to close on Escape",
    )

    await H.hover(dev, { name: "^claude", selector: '[role="tab"]' })
    await H.press(dev, { name: "^Tab actions$", selector: "button", nth: 0 })
    await H.hover(dev, { name: "^Change provider…$", selector: "[role=menuitem]" })
    await checkMenu(H, dev, "a tab's Change provider submenu")
    await dev.page.keyboard.press("Escape")
  },
}
