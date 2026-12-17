// The agent menu's Held-back variables dialog names what dux left out of the
// agent's environment and never shows a value, closes on Escape and on Close, and
// hands focus back to the menu button that opened it.
const { AGENT } = require("../dialogs.js")

const TITLE = "^Held-back variables: "
// Shorter than this a value could appear in the dialog's own words by chance.
const LONGEST_VALUE_TO_IGNORE = 3

// The environment dux itself runs with, by name; the variables it holds back
// from an agent's CLI are among them.
function duxEnvironment(H) {
  const raw = H.lib.containerSh(`tr '\\0' '\\n' < /proc/1/environ`)
  return Object.fromEntries(
    raw
      .split("\n")
      .filter((line) => line.includes("="))
      .map((line) => [line.slice(0, line.indexOf("=")), line.slice(line.indexOf("=") + 1)]),
  )
}

async function openDialog(H, dev) {
  await H.paneMenu(dev, "^Held-back variables…$")
  return H.waitForDialog(dev, TITLE)
}

async function expectFocusBack(H, dev, closedBy) {
  const back = await H.focusIsMarked(dev.page, "opener")
  H.expect(
    back.same,
    `closing Held-back variables on ${closedBy} should put focus back on the "Session actions" button that opened it (${back.marked}); focus is on ${(await H.focused(dev.page)).what}`,
  )
}

module.exports = {
  protects:
    "The agent menu's Held-back variables dialog lists the names dux held back from the agent's running tab as chips and shows none of their values, closes on Escape and on Close, and puts focus back on the menu button, on a computer and on a phone.",
  async run(ctx, H) {
    const id = await H.agentId(AGENT)
    const held = (await H.lib.get("/api/v1/sessions")).find((s) => s.id === id).tabs.flatMap((t) => t.held_back_variables ?? [])
    H.expect(held.length > 0, `${AGENT}'s running tab should have variables held back for this check to read; it has none`)
    const environment = duxEnvironment(H)
    const values = held.map((name) => environment[name]).filter((v) => v && v.length > LONGEST_VALUE_TO_IGNORE)
    H.expect(
      values.length > 0,
      `at least one held-back variable (${held.join(", ")}) should hold a value longer than ${LONGEST_VALUE_TO_IGNORE} characters in dux's environment, so the check can look for it; none does`,
    )

    for (const kind of ["computer", "phone"]) {
      const dev = await H.device(ctx, kind)
      await H.goto(dev, H.agentHash(id))
      // The computer drives the agent first; the phone takes it over from there.
      if (kind === "computer") await H.drive(dev)
      else await H.takeOver(dev)

      const dialog = await openDialog(H, dev)
      const shown = await dev.page.evaluate(() => {
        const open = [...document.querySelectorAll('[role="dialog"]')].at(-1)
        return {
          chips: [...open.querySelectorAll('[data-slot="inline-code"]')].map((c) => c.textContent.trim()),
          text: open.textContent.replace(/\s+/g, " ").trim(),
        }
      })
      const missing = held.filter((name) => !shown.chips.includes(name))
      H.expect(
        missing.length === 0,
        `on a ${kind} "${dialog.name}" should name every held-back variable as a chip; ${missing.join(", ")} ${missing.length === 1 ? "is" : "are"} missing from ${JSON.stringify(shown.chips)}`,
      )
      const leaked = values.filter((value) => shown.text.includes(value))
      H.expect(
        leaked.length === 0,
        `on a ${kind} "${dialog.name}" should never show a variable's value; it shows ${JSON.stringify(leaked)}`,
      )

      await dev.page.keyboard.press("Escape")
      await H.waitForNoDialog(dev, `Held-back variables on Escape on a ${kind}`)
      await expectFocusBack(H, dev, `Escape on a ${kind}`)

      await openDialog(H, dev)
      await H.press(dev, { name: "^Close$", selector: "button", within: H.DIALOG })
      await H.waitForNoDialog(dev, `Held-back variables on Close on a ${kind}`)
      await expectFocusBack(H, dev, `Close on a ${kind}`)
    }
  },
}
